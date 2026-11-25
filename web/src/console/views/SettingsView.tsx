import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ChevronDown,
  Copy,
  Download,
  ExternalLink,
  Fingerprint,
  FolderOpen,
  HardDrive,
  KeyRound,
  Loader2,
  Plus,
  ShieldCheck,
  Smartphone,
  Sparkles,
  Trash2,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { idFromName, title, when, words } from "@/lib/format";
import { applyTheme, homesteadEmblem } from "@/lib/theme";
import { registerPasskey } from "@/lib/webauthn";
import { useHomestead } from "../context/HomesteadContext";
import {
  AgentRunCard,
  promptForAgentTask,
  taskKindLabel,
  type AgentHarness,
  type AgentRun,
} from "./StudioView";
import { AppearancePicker } from "@/components/shared/appearance-picker";
import { EmptyState } from "@/components/shared/empty-state";
import { PageHeader } from "@/components/shared/page-header";
import { QrCode } from "@/components/shared/qr-code";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Separator } from "@/components/ui/separator";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Textarea } from "@/components/ui/textarea";

type SettingsTab = "general" | "backups" | "ai" | "security";

interface DetectedLocalModel {
  kind: string;
  providerName: string;
  baseUrl: string;
  name: string;
  vision: boolean;
}

async function copyText(text: string, label = "Copied to clipboard") {
  try {
    await navigator.clipboard.writeText(text);
    toast.success(label);
  } catch {
    window.prompt("Copy this:", text);
  }
}

function PhoneConnectCard({ connectCode }: { connectCode: any }) {
  if (!connectCode) return null;

  if (!connectCode.phones_can_reach) {
    if (connectCode.lan_url && connectCode.lan_svg) {
      return (
        <Card>
          <CardHeader className="pb-3">
            <CardTitle className="flex items-center gap-2 text-base">
              <Smartphone className="size-4 text-primary" />
              Connect on home Wi-Fi
            </CardTitle>
            <CardDescription>
              On the same home Wi-Fi, scan this code on your phone or open the address below.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-3">
            <QrCode svg={connectCode.lan_svg} />
            <div className="flex flex-wrap items-center gap-2">
              <code className="rounded-md border border-border bg-muted/60 px-2.5 py-1 text-xs">
                {connectCode.lan_url}
              </code>
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => copyText(connectCode.lan_url, "Address copied")}
              >
                <Copy className="mr-1.5 size-3.5" />
                Copy
              </Button>
            </div>
            <p className="text-xs text-muted-foreground">
              Want to reach your Homestead away from home too? An admin can turn on a front door or
              Tailscale.
            </p>
          </CardContent>
        </Card>
      );
    }
    return (
      <Card>
        <CardHeader className="pb-3">
          <CardTitle className="flex items-center gap-2 text-base">
            <Smartphone className="size-4 text-primary" />
            Connect a phone app
          </CardTitle>
        </CardHeader>
        <CardContent>
          <p className="text-sm text-muted-foreground">
            Phones reach your Homestead on home Wi-Fi or through its front door. Once an admin turns one
            on, the code to scan shows here.
          </p>
        </CardContent>
      </Card>
    );
  }

  return (
    <Card>
      <CardHeader className="pb-3">
        <CardTitle className="flex items-center gap-2 text-base">
          <Smartphone className="size-4 text-primary" />
          Connect a phone app
        </CardTitle>
        <CardDescription>
          In an app that works with Homestead, choose to connect, then scan this or type the address:
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3">
        {connectCode.svg && <QrCode svg={connectCode.svg} />}
        <div className="flex flex-wrap items-center gap-2">
          <code className="rounded-md border border-border bg-muted/60 px-2.5 py-1 text-xs">
            {connectCode.url}
          </code>
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => copyText(connectCode.url, "Address copied")}
          >
            <Copy className="mr-1.5 size-3.5" />
            Copy
          </Button>
        </div>
      </CardContent>
    </Card>
  );
}

function AgentTokenCard() {
  const [name, setName] = useState("Claude Code");
  const [busy, setBusy] = useState(false);
  const [issued, setIssued] = useState<{ token: string; cmd: string; name: string } | null>(null);
  const [err, setErr] = useState("");

  const handleConnect = async () => {
    setBusy(true);
    setErr("");
    try {
      const id = idFromName(name).slice(0, 30) || "agent";
      await api("POST", `apps?id=${encodeURIComponent(id)}`, {
        display_name: name.trim() || "Agent",
        scopes: ["schema:read", "sandboxes:write", "proposals:write"],
      });
      const t = await api<{ token: string }>("POST", `apps/${id}:issueToken`, {});
      const url = window.location.origin;
      const cmd = `claude mcp add --transport http homestead ${url}/mcp --header "Authorization: Bearer ${t.token}"`;
      setIssued({ token: t.token, cmd, name: name.trim() || "Agent" });
    } catch (e: any) {
      setErr(e?.message || String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-3 rounded-lg border border-border bg-muted/30 p-4">
      <p className="text-xs text-muted-foreground">
        It works in a practice copy with made-up data and can only suggest installs; you approve them under
        Proposals.
      </p>
      <div className="space-y-1.5">
        <Label htmlFor="agent-token-name">Agent name</Label>
        <Input id="agent-token-name" value={name} onChange={(e) => setName(e.target.value)} required />
      </div>
      <Button type="button" size="sm" disabled={busy} onClick={handleConnect}>
        {busy && <Loader2 className="mr-1.5 size-3.5 animate-spin" />}
        Connect
      </Button>
      {err && (
        <Alert variant="destructive">
          <AlertDescription>{err}</AlertDescription>
        </Alert>
      )}
      {issued && (
        <div className="space-y-2.5 rounded-lg border border-border bg-card p-3.5 text-sm">
          <p>
            <strong>Shown only now.</strong> This token doesn&apos;t expire, so prefer signing in when the
            agent supports it.
          </p>
          <pre className="overflow-x-auto rounded-md bg-muted p-2.5 font-mono text-xs">{issued.token}</pre>
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => copyText(issued.token, "Token copied")}
          >
            <Copy className="mr-1.5 size-3.5" />
            Copy token
          </Button>
          <p className="text-xs text-muted-foreground">For example, in Claude Code:</p>
          <pre className="overflow-x-auto rounded-md bg-muted p-2.5 font-mono text-xs">{issued.cmd}</pre>
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => copyText(issued.cmd, "Command copied")}
          >
            <Copy className="mr-1.5 size-3.5" />
            Copy command
          </Button>
          <p className="text-xs text-muted-foreground">
            To disconnect it, uninstall &ldquo;{issued.name}&rdquo; under Apps.
          </p>
        </div>
      )}
    </div>
  );
}

function AgentsSection({
  isAdmin,
  connections,
  harnessInfo,
  onReload,
}: {
  isAdmin: boolean;
  connections: any[];
  harnessInfo: { via_front_door?: boolean; harnesses?: AgentHarness[] } | null;
  onReload: () => void;
}) {
  const mcpUrl = `${window.location.origin}/mcp`;
  const claudeCliCmd = `claude mcp add --transport http --scope user homestead ${mcpUrl}`;
  const codexCliCmd = `codex mcp add homestead --url ${mcpUrl}`;
  const geminiCliCmd = `gemini mcp add --transport http --scope user homestead ${mcpUrl}`;

  const harnesses = harnessInfo?.harnesses || [];
  const codexH = harnesses.find((x) => x.id === "codex");
  const geminiH = harnesses.find((x) => x.id === "gemini");
  const claudeH = harnesses.find((x) => x.id === "claude");

  const [codexPath, setCodexPath] = useState(codexH?.configured_path || "");
  const [geminiPath, setGeminiPath] = useState(geminiH?.configured_path || "");
  const [savingPaths, setSavingPaths] = useState(false);

  useEffect(() => {
    setCodexPath(codexH?.configured_path || "");
    setGeminiPath(geminiH?.configured_path || "");
  }, [codexH?.configured_path, geminiH?.configured_path]);

  const guides = [
    {
      name: "Claude (Desktop & claude.ai)",
      steps: [
        "Open Settings → Connectors in Claude.",
        "Add a custom connector and paste your Homestead MCP address.",
        "Click Connect and sign in to your Homestead when prompted.",
      ],
      copyLabel: "Copy MCP address",
      copyValue: mcpUrl,
    },
    {
      name: "Claude Code (CLI)",
      steps: [
        "Run the command below in your terminal (first-party Claude Code MCP).",
        "Start Claude Code and run /mcp to sign in to your Homestead.",
        "Ask it to check list_agent_tasks or build an app.",
      ],
      copyLabel: "Copy Claude Code command",
      copyValue: claudeCliCmd,
    },
    {
      name: "ChatGPT (OpenAI)",
      steps: [
        "Open Settings → Connectors (or Apps) in ChatGPT.",
        "Add a new MCP server using your Homestead MCP address.",
        "Sign in to your Homestead when prompted to approve access.",
      ],
      copyLabel: "Copy MCP address",
      copyValue: mcpUrl,
    },
    {
      name: "Codex CLI (OpenAI)",
      steps: [
        "Run the command below to connect Codex CLI over MCP.",
        "Sign in to your Homestead when prompted (or launch Codex locally from Agent Tasks).",
        "Ask it to check list_agent_tasks or propose an app.",
      ],
      copyLabel: "Copy Codex CLI command",
      copyValue: codexCliCmd,
    },
    {
      name: "Gemini (Connected Apps)",
      steps: [
        "Open Connected Apps / MCP extensions in Gemini.",
        "Add a custom MCP server with your Homestead MCP address.",
        "Sign in to your Homestead to approve build-only access.",
      ],
      copyLabel: "Copy MCP address",
      copyValue: mcpUrl,
    },
    {
      name: "Gemini CLI (Google)",
      steps: [
        "Run the command below to register Homestead in Gemini CLI.",
        "Sign in to your Homestead when prompted (or launch Gemini CLI locally from Agent Tasks).",
        "Ask it to check list_agent_tasks or build an app.",
      ],
      copyLabel: "Copy Gemini CLI command",
      copyValue: geminiCliCmd,
    },
    {
      name: "Cursor",
      steps: [
        "Open Cursor Settings → MCP Servers.",
        "Add an HTTP server with your Homestead MCP address.",
        "Approve sign-in in your browser when Cursor connects.",
      ],
      copyLabel: "Copy MCP address",
      copyValue: mcpUrl,
    },
  ];

  const renderHarnessRow = (item?: AgentHarness) => {
    if (!item) return null;
    const badgeLabel =
      item.mode === "first_party_mcp_only"
        ? "First-party MCP only"
        : item.runnable
          ? item.version
            ? `Ready · ${item.version}`
            : "Ready"
          : item.installed && harnessInfo?.via_front_door
            ? "Installed (home network only)"
            : "Not installed";
    return (
      <div
        key={item.id}
        className="flex flex-col gap-1 rounded-lg border border-border bg-muted/30 px-3.5 py-2.5 text-sm"
      >
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-medium">{item.display_name}</span>
          <Badge variant={item.runnable ? "default" : "secondary"}>{badgeLabel}</Badge>
        </div>
        <p className="text-xs text-muted-foreground">
          {item.note ||
            (item.binary_path
              ? `Detected at ${item.binary_path} (${item.protocol})`
              : item.install_hint || "")}
        </p>
      </div>
    );
  };

  return (
    <Card id="agents">
      <CardHeader className="pb-3">
        <CardTitle className="text-lg">AI assistants</CardTitle>
        <CardDescription>
          Connect the AI assistant you already use — no developer API key required. Your assistant signs in
          to your Homestead over MCP, works in a practice copy, and suggests changes you approve under
          Proposals.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-5">
        <div className="flex flex-wrap items-center gap-2">
          <code className="rounded-md border border-border bg-muted/60 px-2.5 py-1.5 text-xs">
            {mcpUrl}
          </code>
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => copyText(mcpUrl, "Homestead MCP address copied")}
          >
            <Copy className="mr-1.5 size-3.5" />
            Copy Homestead MCP address
          </Button>
        </div>

        <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
          {guides.map((g) => (
            <div
              key={g.name}
              className="flex flex-col justify-between gap-3 rounded-lg border border-border bg-card p-3.5 text-sm"
            >
              <div className="space-y-1.5">
                <strong className="block text-foreground">{g.name}</strong>
                <ol className="list-decimal space-y-1 pl-4 text-xs text-muted-foreground">
                  {g.steps.map((step, idx) => (
                    <li key={idx}>{step}</li>
                  ))}
                </ol>
              </div>
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="w-fit"
                onClick={() => copyText(g.copyValue, `${g.name} copied`)}
              >
                <Copy className="mr-1.5 size-3.5" />
                {g.copyLabel}
              </Button>
            </div>
          ))}
        </div>

        {isAdmin && harnessInfo && Array.isArray(harnessInfo.harnesses) && (
          <div className="space-y-3">
            <h3 className="text-sm font-medium text-muted-foreground">
              Local CLI runners on this computer (optional)
            </h3>
            <div className="grid gap-2 sm:grid-cols-3">
              {renderHarnessRow(codexH)}
              {renderHarnessRow(geminiH)}
              {renderHarnessRow(claudeH)}
            </div>

            {!harnessInfo.via_front_door && (
              <Collapsible>
                <CollapsibleTrigger asChild>
                  <Button type="button" variant="ghost" size="sm" className="gap-1.5 px-2 text-xs text-muted-foreground">
                    <ChevronDown className="size-3.5" />
                    Custom Codex / Gemini CLI paths
                  </Button>
                </CollapsibleTrigger>
                <CollapsibleContent className="mt-2 space-y-3 rounded-lg border border-border bg-muted/30 p-4">
                  <p className="text-xs text-muted-foreground">
                    Leave blank to auto-detect on PATH. Each local run uses an empty scratch folder and a
                    temporary build-only token revoked when the run finishes.
                  </p>
                  <div className="grid gap-3 sm:grid-cols-2">
                    <div className="space-y-1.5">
                      <Label htmlFor="codex-path">Codex CLI path (`codex`)</Label>
                      <Input
                        id="codex-path"
                        value={codexPath}
                        onChange={(e) => setCodexPath(e.target.value)}
                        placeholder={codexH?.binary_path || "Auto-detect `codex` on PATH"}
                      />
                    </div>
                    <div className="space-y-1.5">
                      <Label htmlFor="gemini-path">Gemini CLI path (`gemini`)</Label>
                      <Input
                        id="gemini-path"
                        value={geminiPath}
                        onChange={(e) => setGeminiPath(e.target.value)}
                        placeholder={geminiH?.binary_path || "Auto-detect `gemini` on PATH"}
                      />
                    </div>
                  </div>
                  <Button
                    type="button"
                    size="sm"
                    disabled={savingPaths}
                    onClick={async () => {
                      setSavingPaths(true);
                      try {
                        await api("PATCH", "homestead/agent-harnesses", {
                          codex_bin: codexPath.trim(),
                          gemini_bin: geminiPath.trim(),
                        });
                        toast.success("CLI paths saved");
                        onReload();
                      } catch (e: any) {
                        toast.error(e?.message || "Could not save paths");
                      } finally {
                        setSavingPaths(false);
                      }
                    }}
                  >
                    {savingPaths && <Loader2 className="mr-1.5 size-3.5 animate-spin" />}
                    Save paths
                  </Button>
                </CollapsibleContent>
              </Collapsible>
            )}
          </div>
        )}

        <Separator />

        <div className="space-y-2.5">
          <h3 className="text-sm font-medium text-muted-foreground">Connected assistants and apps</h3>
          {connections.length > 0 ? (
            <div className="rounded-lg border border-border">
              <Table>
                <TableBody>
                  {connections.map((c) => (
                    <TableRow key={c.path || c.client_name}>
                      <TableCell className="font-medium">{c.client_name}</TableCell>
                      <TableCell className="text-xs text-muted-foreground">
                        by {String(c.person || "").replace("people/", "")} ·{" "}
                        {c.last_used_time
                          ? `used ${when(c.last_used_time)}`
                          : `connected ${when(c.create_time)}`}
                      </TableCell>
                      <TableCell className="text-xs">
                        {c.kind === "app"
                          ? ({
                              ready: "App · working",
                              waiting: "App · waiting for you, under Apps",
                              declined: "App · not allowed",
                            } as Record<string, string>)[c.access] || c.access
                          : c.read_until && new Date(c.read_until) > new Date()
                            ? `Can read ${(c.read_scopes || [])
                                .map((sc: string) => words(sc.replace(":read", "")))
                                .join(", ")} until ${when(c.read_until)}`
                            : "Builds only"}
                      </TableCell>
                      <TableCell className="text-right">
                        <Button
                          type="button"
                          size="sm"
                          variant="destructive"
                          onClick={async () => {
                            try {
                              await api("DELETE", c.path);
                              toast.success("Disconnected");
                              onReload();
                            } catch (e: any) {
                              toast.error(e?.message || "Could not disconnect");
                            }
                          }}
                        >
                          Disconnect
                        </Button>
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </div>
          ) : (
            <p className="text-sm text-muted-foreground">No AI assistants connected yet.</p>
          )}
        </div>

        <Collapsible>
          <CollapsibleTrigger asChild>
            <Button type="button" variant="ghost" size="sm" className="gap-1.5 px-2 text-xs text-muted-foreground">
              <ChevronDown className="size-3.5" />
              For assistants that can&apos;t sign in: make a token
            </Button>
          </CollapsibleTrigger>
          <CollapsibleContent className="mt-2">
            <AgentTokenCard />
          </CollapsibleContent>
        </Collapsible>
      </CardContent>
    </Card>
  );
}

function AgentTasksCard({
  isAdmin,
  harnessInfo,
}: {
  isAdmin: boolean;
  harnessInfo: { via_front_door?: boolean; harnesses?: AgentHarness[] } | null;
}) {
  const [kind, setKind] = useState("build_app");
  const [titleText, setTitleText] = useState("");
  const [detail, setDetail] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [formError, setFormError] = useState("");
  const [createdTask, setCreatedTask] = useState<any>(null);
  const [tasks, setTasks] = useState<any[]>([]);
  const [runs, setRuns] = useState<AgentRun[]>([]);

  const runnableHarnesses = useMemo(
    () => (harnessInfo?.harnesses || []).filter((x) => x.runnable && (x.id === "codex" || x.id === "gemini")),
    [harnessInfo?.harnesses],
  );

  const loadTasks = useCallback(async () => {
    const res = await api<any>("GET", "agent-tasks").catch(() => ({ agent_tasks: [] }));
    const all = Array.isArray(res.agent_tasks) ? res.agent_tasks : res.results || [];
    setTasks(all.filter((t: any) => t.state === "open" || t.state === "claimed"));
  }, []);

  const loadRuns = useCallback(async () => {
    if (!isAdmin) return;
    const res = await api<any>("GET", "agent-runs").catch(() => ({ agent_runs: [] }));
    const list = Array.isArray(res.agent_runs) ? res.agent_runs : res.results || [];
    setRuns(list.slice(0, 5));
  }, [isAdmin]);

  useEffect(() => {
    loadTasks();
    loadRuns();
  }, [loadTasks, loadRuns]);

  const launchTaskRun = async (task: any, harnessId: string) => {
    try {
      const started = await api<AgentRun>("POST", `agent-tasks/${encodeURIComponent(task.id)}:run`, {
        harness: harnessId,
      });
      setRuns((prev) => [started, ...prev.filter((r) => r.id !== started.id)].slice(0, 5));
      toast.success(`Started run with ${harnessId === "codex" ? "Codex" : "Gemini CLI"}`);
    } catch (e: any) {
      toast.error(e?.message || "Could not start run");
    }
  };

  const handleAddTask = async () => {
    setFormError("");
    const trimmed = titleText.trim();
    if (!trimmed) {
      setFormError("Type a short request first.");
      return;
    }
    setSubmitting(true);
    try {
      const created = await api("POST", "agent-tasks", {
        kind,
        title: trimmed,
        detail: detail.trim(),
        context: {},
      });
      setTitleText("");
      setDetail("");
      setCreatedTask(created);
      await loadTasks();
    } catch (e: any) {
      setFormError(e?.message || String(e));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <Card>
      <CardHeader className="pb-3">
        <CardTitle className="text-lg">Agent tasks</CardTitle>
        <CardDescription>
          Describe what you want in plain English, then run it with Codex or Gemini CLI on this computer,
          or copy the prompt into Claude, ChatGPT, Gemini, or Cursor.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-4">
        {harnessInfo?.via_front_door && isAdmin && (
          <p className="text-xs text-muted-foreground">
            Local CLI runners are only available on your home network or this computer. Copy a prompt below
            to use your connected assistant remotely.
          </p>
        )}

        <div className="grid gap-3">
          <div className="space-y-1.5">
            <Label htmlFor="task-kind">What would you like help with?</Label>
            <select
              id="task-kind"
              value={kind}
              onChange={(e) => setKind(e.target.value)}
              className="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs"
            >
              <option value="build_app">Build a new app</option>
              <option value="change_app">Change an existing app</option>
              <option value="remix_app">Remix an app</option>
              <option value="mesh_schemas">Connect two apps together</option>
              <option value="custom">Something else</option>
            </select>
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="task-title">Request</Label>
            <Input
              id="task-title"
              value={titleText}
              onChange={(e) => setTitleText(e.target.value)}
              placeholder='e.g. "Build a family recipe book" or "Connect MealPlanner to GroceryGo"'
            />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="task-detail">Extra details (optional)</Label>
            <Textarea
              id="task-detail"
              value={detail}
              onChange={(e) => setDetail(e.target.value)}
              placeholder="Optional details (what fields, pages, or connections you want)…"
              className="min-h-[76px]"
            />
          </div>
          <div>
            <Button type="button" disabled={submitting} onClick={handleAddTask}>
              {submitting && <Loader2 className="mr-1.5 size-4 animate-spin" />}
              Add task
            </Button>
          </div>
        </div>

        {formError && (
          <Alert variant="destructive">
            <AlertDescription>{formError}</AlertDescription>
          </Alert>
        )}

        {createdTask && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-primary/25 bg-accent/50 px-3.5 py-2.5 text-sm">
            <span>Added &ldquo;{createdTask.title}&rdquo; to your assistant&apos;s task queue.</span>
            <div className="flex flex-wrap gap-2">
              {runnableHarnesses.map((hr) => (
                <Button key={hr.id} type="button" size="sm" onClick={() => launchTaskRun(createdTask, hr.id)}>
                  Run with {hr.id === "codex" ? "Codex" : "Gemini CLI"}
                </Button>
              ))}
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => copyText(promptForAgentTask(createdTask), "Prompt copied")}
              >
                <Copy className="mr-1.5 size-3.5" />
                Copy prompt (Claude / MCP)
              </Button>
            </div>
          </div>
        )}

        <Separator />

        {tasks.length > 0 ? (
          <div className="space-y-2.5">
            {tasks.map((t) => (
              <div
                key={t.id}
                className="flex flex-col justify-between gap-3 rounded-lg border border-border bg-card p-3.5 sm:flex-row sm:items-start"
              >
                <div className="space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <Badge variant={t.kind === "schema_migration" ? "destructive" : "secondary"}>
                      {taskKindLabel(t.kind)}
                    </Badge>
                    <strong className="text-sm text-foreground">{t.title}</strong>
                  </div>
                  {t.detail && (
                    <p className="whitespace-pre-wrap text-xs text-muted-foreground">{t.detail}</p>
                  )}
                  <div className="flex flex-wrap items-center gap-2 pt-1 text-xs text-muted-foreground">
                    <Badge variant="outline" className="font-normal">
                      {t.state === "claimed" ? `In progress (${t.claimed_by || "assistant"})` : "Waiting"}
                    </Badge>
                    <span>Asked by {String(t.created_by || "").replace("people/", "")}</span>
                    {t.create_time && <span>{when(t.create_time)}</span>}
                  </div>
                </div>
                <div className="flex shrink-0 flex-wrap gap-1.5">
                  {runnableHarnesses.map((hr) => (
                    <Button key={hr.id} type="button" size="sm" onClick={() => launchTaskRun(t, hr.id)}>
                      Run with {hr.id === "codex" ? "Codex" : "Gemini CLI"}
                    </Button>
                  ))}
                  <Button
                    type="button"
                    size="sm"
                    variant={runnableHarnesses.length ? "outline" : "default"}
                    onClick={() => copyText(promptForAgentTask(t), "Prompt copied")}
                  >
                    <Copy className="mr-1.5 size-3.5" />
                    Copy prompt (Claude / MCP)
                  </Button>
                  {isAdmin && (
                    <Button
                      type="button"
                      size="sm"
                      variant="destructive"
                      onClick={async () => {
                        try {
                          await api("POST", `agent-tasks/${encodeURIComponent(t.id)}:dismiss`, {});
                          await loadTasks();
                        } catch (e: any) {
                          toast.error(e?.message || "Could not dismiss task");
                        }
                      }}
                    >
                      Dismiss
                    </Button>
                  )}
                </div>
              </div>
            ))}
          </div>
        ) : (
          <p className="text-sm text-muted-foreground">
            No open tasks right now. Add a request above and hand it off to your AI assistant.
          </p>
        )}

        {isAdmin && runs.length > 0 && (
          <div className="space-y-2.5 pt-2">
            <h3 className="text-sm font-medium text-muted-foreground">Local assistant runs</h3>
            {runs.map((r) => (
              <AgentRunCard key={r.id} initialRun={r} onFinished={() => loadTasks()} />
            ))}
          </div>
        )}
      </CardContent>
    </Card>
  );
}

export function SettingsView({ query }: { query?: string }) {
  const { homestead, me, setHomestead, refreshBadges } = useHomestead();
  const isAdmin = me?.role === "admin";
  const meId = String(me?.principal || "").replace("people/", "");

  const effectiveQuery =
    query !== undefined && query !== null
      ? query
      : window.location.hash.includes("?")
        ? window.location.hash.split("?")[1]
        : "";
  const qParams = useMemo(() => new URLSearchParams(effectiveQuery || ""), [effectiveQuery]);
  const initialTab = useMemo<SettingsTab>(() => {
    const t = qParams.get("tab") || (qParams.get("section") === "agents" ? "ai" : "general");
    return (["general", "backups", "ai", "security"] as const).includes(t as SettingsTab)
      ? (t as SettingsTab)
      : "general";
  }, [qParams]);

  const [activeTab, setActiveTab] = useState<SettingsTab>(initialTab);
  const [loading, setLoading] = useState(true);

  // Loaded data
  const [authEvents, setAuthEvents] = useState<any[]>([]);
  const [stewardSettings, setStewardSettings] = useState<any>({ enabled: true, model: { where: "off" } });
  const [aiSettings, setAiSettings] = useState<any>({
    mode: "off",
    tiers: {
      fast: { provider: "off", model: "" },
      smart: { provider: "off", model: "" },
      vision: { provider: "off", model: "" },
    },
  });
  const [detectedLocalModels, setDetectedLocalModels] = useState<DetectedLocalModel[]>([]);
  const [backupSettings, setBackupSettings] = useState<any>({});
  const [backups, setBackups] = useState<any[]>([]);
  const [accessLog, setAccessLog] = useState<any[]>([]);
  const [regSources, setRegSources] = useState<string[]>(["rambleraptor/homestead2"]);
  const [connectCode, setConnectCode] = useState<any>(null);
  const [agentConnections, setAgentConnections] = useState<any[]>([]);
  const [harnessInfo, setHarnessInfo] = useState<{ via_front_door?: boolean; harnesses?: AgentHarness[] } | null>(
    null,
  );

  // General form state
  const [displayName, setDisplayName] = useState("");
  const [remoteAccess, setRemoteAccess] = useState("local");
  const [relayUri, setRelayUri] = useState("");
  const [fdName, setFdName] = useState("");
  const [fdFp, setFdFp] = useState("");
  const [savingGeneral, setSavingGeneral] = useState(false);
  const [generalError, setGeneralError] = useState("");

  // Appearance state
  const [emblem, setEmblem] = useState(() => homesteadEmblem(homestead));
  const [accent, setAccent] = useState(() => String(homestead?.accent_color || "#2f6f4e"));

  // Registry state
  const [newRegSource, setNewRegSource] = useState("");
  const [regError, setRegError] = useState("");

  // Backups state
  const [backupFolder, setBackupFolder] = useState("");
  const [backupNotice, setBackupNotice] = useState("");
  const [newRecoveryKey, setNewRecoveryKey] = useState("");
  const [verifyKey, setVerifyKey] = useState("");
  const [verifyingBackup, setVerifyingBackup] = useState(false);
  const [verifyResult, setVerifyResult] = useState<any>(null);
  const [backingUp, setBackingUp] = useState(false);

  // AI Models state
  const [fastTier, setFastTier] = useState("off");
  const [smartTier, setSmartTier] = useState("off");
  const [visionTier, setVisionTier] = useState("off");
  const [localKind, setLocalKind] = useState("ollama");
  const [localUrl, setLocalUrl] = useState("");
  const [manualLocalModel, setManualLocalModel] = useState("");
  const [cloudKind, setCloudKind] = useState("openai");
  const [openaiAuthMode, setOpenaiAuthMode] = useState("api_key");
  const [cloudBaseUrl, setCloudBaseUrl] = useState("");
  const [cloudApiKey, setCloudApiKey] = useState("");
  const [cloudFastModel, setCloudFastModel] = useState("");
  const [cloudSmartModel, setCloudSmartModel] = useState("");
  const [cloudVisionModel, setCloudVisionModel] = useState("");
  const [cloudSuggestions, setCloudSuggestions] = useState<any[]>([]);
  const [cloudOpen, setCloudOpen] = useState(false);
  const [aiTestResult, setAiTestResult] = useState<any>(null);
  const [testingAi, setTestingAi] = useState(false);
  const [siwcStatus, setSiwcStatus] = useState<{
    state: "idle" | "starting" | "waiting" | "error";
    url?: string;
    message?: string;
  }>({ state: "idle" });
  const siwcPollRef = useRef<ReturnType<typeof setInterval> | null>(null);

  // Steward state
  const [stewardEnabled, setStewardEnabled] = useState(true);
  const [stewardResult, setStewardResult] = useState<{ count: number } | null>(null);

  // Apps folder on disk state
  const [appStorageSettings, setAppStorageSettings] = useState<any>({});
  const [appStorageFolder, setAppStorageFolder] = useState("");
  const [savingAppStorage, setSavingAppStorage] = useState(false);

  // Passkey registration state (Security tab)
  const [registeringPasskey, setRegisteringPasskey] = useState(false);

  const stopSiwcPoll = useCallback(() => {
    if (siwcPollRef.current) {
      clearInterval(siwcPollRef.current);
      siwcPollRef.current = null;
    }
  }, []);

  useEffect(() => () => stopSiwcPoll(), [stopSiwcPoll]);

  useEffect(() => {
    setActiveTab(initialTab);
  }, [initialTab]);

  useEffect(() => {
    if (homestead) {
      setDisplayName(String(homestead.display_name || ""));
      setRemoteAccess(String(homestead.remote_access || "local"));
      const fd = (homestead.front_door as any) || {};
      setRelayUri(fd.relay || "");
      setFdName(fd.name || "");
      setFdFp(fd.fingerprint || "");
      setEmblem(homesteadEmblem(homestead));
      setAccent(String(homestead.accent_color || "#2f6f4e"));
    }
  }, [homestead]);

  const loadAll = useCallback(
    async (silent = false) => {
      if (!silent) setLoading(true);
      const [
        eventsRes,
        stewardRes,
        aiRes,
        aiModelsRes,
        stewardModelsRes,
        backupSetRes,
        backupsRes,
        accessRes,
        regRes,
        codeRes,
        connRes,
        hInfoRes,
        appStorageRes,
      ] = await Promise.all([
        api<any>("GET", "auth-events").catch(() => ({ results: [] })),
        api<any>("GET", "homestead/steward-settings").catch(() => ({ enabled: true, model: { where: "off" } })),
        api<any>("GET", "homestead/ai-settings").catch(() => ({
          mode: "off",
          tiers: {
            fast: { provider: "off", model: "" },
            smart: { provider: "off", model: "" },
            vision: { provider: "off", model: "" },
          },
        })),
        api<any>("GET", "homestead/ai-models").catch(() => ({ providers: [] })),
        api<any>("GET", "homestead/steward-models").catch(() => ({ providers: [] })),
        api<any>("GET", "homestead/backup-settings").catch(() => ({})),
        api<any>("GET", "backups").catch(() => ({ results: [] })),
        api<any>("GET", "access-log?days=7").catch(() => ({ results: [] })),
        api<any>("GET", "homestead/registry-settings").catch(() => ({ sources: ["rambleraptor/homestead2"] })),
        api<any>("GET", "homestead:connectCode").catch(() => null),
        api<any>("GET", "agent-connections").catch(() => ({ results: [] })),
        isAdmin ? api<any>("GET", "homestead/agent-harnesses").catch(() => null) : Promise.resolve(null),
        isAdmin ? api<any>("GET", "homestead/app-storage-settings").catch(() => ({})) : Promise.resolve({}),
      ]);

      setAuthEvents(eventsRes?.results || []);
      setStewardSettings(stewardRes || { enabled: true });
      setStewardEnabled(Boolean(stewardRes?.enabled ?? true));
      setAiSettings(aiRes || {});

      const providers =
        Array.isArray(aiModelsRes?.providers) && aiModelsRes.providers.length > 0
          ? aiModelsRes.providers
          : Array.isArray(stewardModelsRes?.providers)
            ? stewardModelsRes.providers
            : [];
      const localList: DetectedLocalModel[] = providers.flatMap((p: any) =>
        (Array.isArray(p.models) ? p.models : []).map((m: any) => ({
          kind: p.kind || "ollama",
          providerName: p.name || "Local",
          baseUrl: p.base_url || "",
          name: typeof m === "string" ? m : m.name,
          vision: Boolean(typeof m === "object" && m.vision),
        })),
      );
      setDetectedLocalModels(localList);

      const tiers = aiRes?.tiers || {};
      const computeTierValue = (tierKey: "fast" | "smart" | "vision") => {
        const cur = tiers[tierKey] || { provider: "off", model: "" };
        if (cur.provider === "off" || !cur.model) return "off";
        if (cur.provider === "cloud") return `cloud||${cur.model}`;
        const matched = localList.find((m) => m.name === cur.model);
        if (matched) return `local||${matched.kind}||${matched.baseUrl}||${matched.name}`;
        return `local||${aiRes?.local_provider?.kind || "ollama"}||${aiRes?.local_provider?.base_url || "http://127.0.0.1:11434"}||${cur.model}`;
      };

      setFastTier(computeTierValue("fast"));
      setSmartTier(computeTierValue("smart"));
      setVisionTier(computeTierValue("vision"));
      setLocalKind(aiRes?.local_provider?.kind || "ollama");
      setLocalUrl(aiRes?.local_provider?.base_url || providers[0]?.base_url || "");
      setManualLocalModel(tiers.fast?.provider === "local" ? tiers.fast.model || "" : "");

      const initCloudKind = aiRes?.cloud_provider?.kind || "openai";
      const initAuthMode =
        initCloudKind === "openai"
          ? aiRes?.cloud_provider?.auth_mode || (aiRes?.openai_signin?.connected ? "chatgpt_signin" : "api_key")
          : "api_key";
      setCloudKind(initCloudKind);
      setOpenaiAuthMode(initAuthMode);
      setCloudBaseUrl(aiRes?.cloud_provider?.base_url || "");
      setCloudFastModel(tiers.fast?.provider === "cloud" ? tiers.fast.model || "" : "");
      setCloudSmartModel(tiers.smart?.provider === "cloud" ? tiers.smart.model || "" : "");
      setCloudVisionModel(tiers.vision?.provider === "cloud" ? tiers.vision.model || "" : "");
      setCloudOpen(
        Boolean(aiRes?.mode === "cloud" || aiRes?.mode === "hybrid" || aiRes?.openai_signin?.connected),
      );

      setBackupSettings(backupSetRes || {});
      setBackupFolder(backupSetRes?.folder || "");
      setBackups(backupsRes?.results || []);
      setAccessLog(accessRes?.results || []);
      setRegSources(Array.isArray(regRes?.sources) ? regRes.sources : ["rambleraptor/homestead2"]);
      setConnectCode(codeRes);
      setAgentConnections(connRes?.results || []);
      setHarnessInfo(hInfoRes);
      setAppStorageSettings(appStorageRes || {});
      setAppStorageFolder(appStorageRes?.folder || "");

      if (!silent) setLoading(false);
    },
    [isAdmin],
  );

  useEffect(() => {
    loadAll(false);
  }, [loadAll]);

  useEffect(() => {
    if (!loading && qParams.get("section") === "agents") {
      setActiveTab("ai");
      setTimeout(() => {
        document.getElementById("agents")?.scrollIntoView({ behavior: "smooth", block: "start" });
      }, 60);
    }
  }, [loading, qParams]);

  // Load cloud model suggestions when cloud provider or auth mode changes
  const loadCloudModels = useCallback(async (kind: string, authMode: string) => {
    try {
      const r = await api<any>(
        "GET",
        `homestead/ai-settings/cloud-models?provider=${encodeURIComponent(kind)}&auth_mode=${encodeURIComponent(authMode)}`,
      );
      setCloudSuggestions(r.models || []);
      if (r.error && authMode === "chatgpt_signin") {
        setSiwcStatus({ state: "error", message: r.error });
      }
    } catch {
      setCloudSuggestions([]);
    }
  }, []);

  useEffect(() => {
    if (!loading) {
      const authMode = cloudKind === "openai" ? openaiAuthMode : "api_key";
      loadCloudModels(cloudKind, authMode);
    }
  }, [loading, cloudKind, openaiAuthMode, loadCloudModels]);

  const handleTabChange = (val: string) => {
    const next = val as SettingsTab;
    setActiveTab(next);
    try {
      window.history.replaceState(null, "", `#/settings?tab=${encodeURIComponent(next)}`);
    } catch {
      // ignore
    }
  };

  const saveRegistrySources = async (nextSources: string[]) => {
    setRegError("");
    try {
      const res = await api<any>("PATCH", "homestead/registry-settings", { sources: nextSources });
      setRegSources(Array.isArray(res.sources) ? res.sources : nextSources);
      toast.success("App registries updated");
    } catch (e: any) {
      setRegError(e?.message || String(e));
    }
  };

  const startChatGptSignIn = async (opts: Record<string, unknown> = {}) => {
    stopSiwcPoll();
    setSiwcStatus({ state: "starting", message: "Starting Sign in with ChatGPT…" });
    try {
      const started = await api<any>("POST", "homestead/ai-settings/openai-signin:start", opts);
      window.open(started.authorize_url, "_blank", "noopener,noreferrer");
      setSiwcStatus({ state: "waiting", url: started.authorize_url });
      siwcPollRef.current = setInterval(async () => {
        try {
          const st = await api<any>("GET", "homestead/ai-settings/openai-signin");
          if (st.attempt && st.attempt.attempt_id === started.attempt_id) {
            if (st.attempt.state === "completed") {
              stopSiwcPoll();
              setSiwcStatus({ state: "idle" });
              toast.success("Connected with ChatGPT");
              loadAll(true);
            } else if (st.attempt.state === "failed") {
              stopSiwcPoll();
              setSiwcStatus({
                state: "error",
                message: st.attempt.error || "Sign in with ChatGPT did not complete.",
              });
            }
          }
        } catch {
          stopSiwcPoll();
        }
      }, 1500);
    } catch (e: any) {
      setSiwcStatus({ state: "error", message: e?.message || String(e) });
    }
  };

  const computeAiPayloadFromPickers = () => {
    const parseSel = (v: string) => {
      if (v === "off") return { provider: "off", model: "", kind: "", baseUrl: "" };
      if (v.startsWith("cloud||")) return { provider: "cloud", model: v.slice(7), kind: "", baseUrl: "" };
      const parts = v.split("||");
      return { provider: "local", model: parts[3] || "", kind: parts[1] || "ollama", baseUrl: parts[2] || "" };
    };
    const f = parseSel(fastTier);
    const sm = parseSel(smartTier);
    const vi = parseSel(visionTier);
    const chosenLocal = [f, sm, vi].find((x) => x.provider === "local");
    const hasLocal = Boolean(chosenLocal);
    const hasCloud = [f, sm, vi].some((x) => x.provider === "cloud");
    const mode = hasLocal && hasCloud ? "hybrid" : hasLocal ? "local" : hasCloud ? "cloud" : "off";

    const payload: any = {
      mode,
      tiers: {
        fast: { provider: f.provider, model: f.model },
        smart: { provider: sm.provider, model: sm.model },
        vision: { provider: vi.provider, model: vi.model },
      },
    };
    if (chosenLocal?.baseUrl) {
      payload.local_provider = { kind: chosenLocal.kind || "ollama", base_url: chosenLocal.baseUrl };
    } else if (localUrl.trim()) {
      payload.local_provider = { kind: localKind, base_url: localUrl.trim() };
    }
    return payload;
  };

  const renderTierOptions = (tierKey: "fast" | "smart" | "vision") => {
    const cur = aiSettings?.tiers?.[tierKey] || { provider: "off", model: "" };
    const options: { value: string; label: string }[] = [{ value: "off", label: "Off" }];
    let matched = cur.provider === "off";

    for (const m of detectedLocalModels) {
      const val = `local||${m.kind}||${m.baseUrl}||${m.name}`;
      if (cur.provider === "local" && cur.model === m.name) matched = true;
      options.push({
        value: val,
        label: `${m.providerName} — ${m.name}${m.vision ? " (vision)" : ""}`,
      });
    }
    if (cur.provider === "local" && cur.model && !matched) {
      const val = `local||${aiSettings?.local_provider?.kind || "ollama"}||${aiSettings?.local_provider?.base_url || "http://127.0.0.1:11434"}||${cur.model}`;
      options.push({ value: val, label: `Local — ${cur.model}` });
    }
    if (cur.provider === "cloud" && cur.model) {
      options.push({ value: `cloud||${cur.model}`, label: `Cloud — ${cur.model}` });
    }
    return options;
  };

  if (loading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-9 w-40" />
        <Skeleton className="h-10 w-80" />
        <Skeleton className="h-64 w-full" />
      </div>
    );
  }

  const fd = (homestead?.front_door as any) || {};
  const lanHttpsOrigin = typeof homestead?.lan_https_origin === "string" ? homestead.lan_https_origin : "";
  const suggestedBackupFolders: { name: string; path: string }[] = Array.isArray(
    backupSettings.suggested_folders,
  )
    ? backupSettings.suggested_folders
    : [];
  const configuredKeyProviders = new Set<string>(aiSettings?.configured_key_providers || []);
  const hasSavedCloudKey =
    configuredKeyProviders.has(cloudKind) ||
    (aiSettings?.cloud_provider?.kind === cloudKind && Boolean(aiSettings?.cloud_provider?.has_api_key));
  const siwc = aiSettings?.openai_signin || {};
  const effectiveCloudAuthMode = cloudKind === "openai" ? openaiAuthMode : "api_key";

  return (
    <div className="space-y-6">
      <PageHeader title="Settings" />

      <Tabs value={activeTab} onValueChange={handleTabChange} className="space-y-6">
        <TabsList className="flex flex-wrap">
          <TabsTrigger value="general">General</TabsTrigger>
          <TabsTrigger value="backups">Backups</TabsTrigger>
          <TabsTrigger value="ai">AI &amp; Assistants</TabsTrigger>
          <TabsTrigger value="security">Security &amp; Activity</TabsTrigger>
        </TabsList>

        {/* ==================== GENERAL TAB ==================== */}
        <TabsContent value="general" className="space-y-6">
          {/* Name & Remote Access */}
          <Card>
            <CardHeader className="pb-3">
              <CardTitle className="text-lg">Your Homestead</CardTitle>
              <CardDescription>Name and who can reach your Homestead.</CardDescription>
            </CardHeader>
            <CardContent className="space-y-4">
              <div className="space-y-1.5">
                <Label htmlFor="hs-display-name">Name</Label>
                <Input
                  id="hs-display-name"
                  value={displayName}
                  onChange={(e) => setDisplayName(e.target.value)}
                />
              </div>

              <div className="space-y-2">
                <Label className="text-sm text-muted-foreground">Who can reach your Homestead</Label>
                <div className="space-y-2">
                  {(
                    [
                      {
                        value: "local",
                        head: "Just this network",
                        text: "Phones and computers at home. Nothing leaves the house.",
                      },
                      {
                        value: "lan_https",
                        head: "Home Wi-Fi over HTTPS",
                        text: "Phones at home with HTTPS and passkeys, without exposing your Homestead to the internet.",
                      },
                      {
                        value: "tailscale",
                        head: "This network and Tailscale",
                        text: "For family members who have Tailscale set up.",
                      },
                      {
                        value: "relay",
                        head: "Anywhere, through the front door",
                        text: "Guests open links from anywhere. The front door passes traffic along and can't read it.",
                      },
                    ] as const
                  ).map((opt) => (
                    <div key={opt.value} className="space-y-2">
                      <label className="flex cursor-pointer items-start gap-3 rounded-lg border border-border bg-card p-3 transition-colors hover:bg-muted/40">
                        <input
                          type="radio"
                          name="remote_access"
                          value={opt.value}
                          checked={remoteAccess === opt.value}
                          onChange={() => setRemoteAccess(opt.value)}
                          className="mt-1 size-4 accent-primary"
                        />
                        <span className="text-sm">
                          <strong className="block text-foreground">{opt.head}</strong>
                          <span className="text-xs text-muted-foreground">{opt.text}</span>
                        </span>
                      </label>

                      {opt.value === "lan_https" && remoteAccess === "lan_https" && (
                        <div className="ml-7 rounded-lg border border-border bg-muted/30 p-3.5 text-sm">
                          {lanHttpsOrigin ? (
                            <p>
                              Home Wi-Fi HTTPS is active at <strong>{lanHttpsOrigin}</strong>.{" "}
                              <a href="#/front-door" className="font-medium text-primary underline underline-offset-4">
                                Manage Home Wi-Fi HTTPS
                              </a>
                            </p>
                          ) : (
                            <Button size="sm" asChild>
                              <a href="#/front-door">Set up Home Wi-Fi HTTPS</a>
                            </Button>
                          )}
                        </div>
                      )}

                      {opt.value === "relay" && remoteAccess === "relay" && (
                        <div className="ml-7 space-y-3 rounded-lg border border-border bg-muted/30 p-3.5 text-sm">
                          {fd.origin ? (
                            <p>
                              Your Homestead is at <strong>{fd.origin}</strong>.{" "}
                              <a href="#/front-door" className="font-medium text-primary underline underline-offset-4">
                                Manage the front door
                              </a>
                            </p>
                          ) : (
                            <>
                              <Button size="sm" asChild>
                                <a href="#/front-door">Set up a front door</a>
                              </Button>
                              <Collapsible>
                                <CollapsibleTrigger asChild>
                                  <Button
                                    type="button"
                                    variant="ghost"
                                    size="sm"
                                    className="gap-1.5 px-2 text-xs text-muted-foreground"
                                  >
                                    <ChevronDown className="size-3.5" />
                                    Use a front door link someone gave you
                                  </Button>
                                </CollapsibleTrigger>
                                <CollapsibleContent className="mt-2 space-y-3">
                                  <div className="space-y-1.5">
                                    <Label htmlFor="relay-in">Front door link or address</Label>
                                    <Input
                                      id="relay-in"
                                      value={relayUri}
                                      onChange={(e) => setRelayUri(e.target.value)}
                                      placeholder="homestead-relay://front.example:7835?fp=… or front.example:7835"
                                    />
                                    <p className="text-xs text-muted-foreground">
                                      Paste the homestead-relay://… link printed by the front door, or
                                      host:port.
                                    </p>
                                  </div>
                                  <div className="space-y-1.5">
                                    <Label htmlFor="fd-name-in">Your name there</Label>
                                    <Input
                                      id="fd-name-in"
                                      value={fdName}
                                      onChange={(e) => setFdName(e.target.value)}
                                      placeholder={idFromName(displayName || "home").replace(/-homestead$/, "")}
                                    />
                                    <p className="text-xs text-muted-foreground">
                                      Lowercase letters, digits and hyphens.
                                    </p>
                                  </div>
                                  <div className="space-y-1.5">
                                    <Label htmlFor="fd-fp-in">Certificate fingerprint (optional with link)</Label>
                                    <Input
                                      id="fd-fp-in"
                                      autoComplete="off"
                                      value={fdFp}
                                      onChange={(e) => setFdFp(e.target.value)}
                                      placeholder="Filled automatically if you paste a homestead-relay:// link"
                                    />
                                    <p className="text-xs text-muted-foreground">
                                      Only needed if you entered host:port by hand.
                                    </p>
                                  </div>
                                </CollapsibleContent>
                              </Collapsible>
                            </>
                          )}
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              </div>

              {generalError && (
                <Alert variant="destructive">
                  <AlertDescription>{generalError}</AlertDescription>
                </Alert>
              )}

              <Button
                type="button"
                disabled={savingGeneral}
                onClick={async () => {
                  setGeneralError("");
                  setSavingGeneral(true);
                  try {
                    const body: any = {
                      display_name: displayName.trim(),
                      remote_access: remoteAccess || "local",
                    };
                    if (body.remote_access === "relay" && !fd.origin) {
                      const raw = relayUri.trim();
                      if (!raw) throw new Error("Set up a front door first.");
                      body.front_door = raw.startsWith("homestead-relay://")
                        ? { connect_uri: raw, name: fdName.trim() }
                        : { relay: raw, name: fdName.trim(), fingerprint: fdFp.trim() };
                    }
                    const updated = await api<any>("PATCH", "homestead", body);
                    setHomestead(updated);
                    applyTheme(updated);
                    toast.success("Settings saved");
                  } catch (e: any) {
                    setGeneralError(e?.message || String(e));
                  } finally {
                    setSavingGeneral(false);
                  }
                }}
              >
                {savingGeneral && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                Save
              </Button>
            </CardContent>
          </Card>

          {/* Appearance */}
          <Card>
            <CardHeader className="pb-3">
              <CardTitle className="text-lg">Appearance</CardTitle>
              <CardDescription>
                Choose the emblem and accent color used across your Homestead&apos;s console, Home
                Launcher, phone icon, apps, and invite pages.
              </CardDescription>
            </CardHeader>
            <CardContent>
              <AppearancePicker
                emblem={emblem}
                accent={accent}
                homestead={homestead}
                showThemeMode
                onChange={async ({ emblem: nextEmblem, accent: nextAccent }) => {
                  setEmblem(nextEmblem);
                  setAccent(nextAccent);
                  try {
                    const updated = await api<any>("PATCH", "homestead", {
                      emblem: nextEmblem,
                      accent_color: nextAccent,
                    });
                    setHomestead(updated);
                    applyTheme(updated);
                    toast.success("Appearance updated");
                  } catch (e: any) {
                    toast.error(e?.message || "Could not update appearance");
                  }
                }}
              />
            </CardContent>
          </Card>

          {/* Connect phone */}
          <PhoneConnectCard connectCode={connectCode} />

          {/* Apps folder on disk */}
          {isAdmin && (
            <Card>
              <CardHeader className="pb-3">
                <CardTitle className="flex items-center gap-2 text-lg">
                  <FolderOpen className="size-4 text-primary" />
                  Apps folder
                </CardTitle>
                <CardDescription>
                  Installed apps live directly in this folder on this computer so you can point
                  coding agents or editors straight at the code. Code edits take effect immediately;
                  changes to <code className="font-mono text-xs">manifest.json</code> wait for your
                  approval.
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-4">
                <div className="space-y-1.5">
                  <Label htmlFor="apps-folder">Folder path</Label>
                  <div className="flex flex-col gap-2 sm:flex-row">
                    <Input
                      id="apps-folder"
                      value={appStorageFolder}
                      onChange={(e) => setAppStorageFolder(e.target.value)}
                      placeholder={appStorageSettings.default_folder || "/path/to/Homestead Apps"}
                      className="flex-1 font-mono text-xs"
                    />
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={async () => {
                        const val = appStorageSettings.folder || appStorageFolder;
                        if (!val) return;
                        try {
                          await navigator.clipboard.writeText(val);
                          toast.success("Copied apps folder path");
                        } catch {
                          window.prompt("Copy path:", val);
                        }
                      }}
                    >
                      <Copy className="mr-1.5 size-3.5" />
                      Copy path
                    </Button>
                  </div>
                  {appStorageSettings.default_folder && (
                    <p className="text-xs text-muted-foreground">
                      Default: <code className="font-mono">{appStorageSettings.default_folder}</code>
                    </p>
                  )}
                </div>

                <div className="flex flex-wrap gap-2">
                  <Button
                    type="button"
                    variant="outline"
                    disabled={savingAppStorage}
                    onClick={async () => {
                      setSavingAppStorage(true);
                      try {
                        const res = await api<any>("PATCH", "homestead/app-storage-settings", {
                          folder: appStorageFolder.trim(),
                        });
                        setAppStorageSettings(res || {});
                        setAppStorageFolder(res?.folder || "");
                        toast.success("Apps folder updated");
                      } catch (e: any) {
                        toast.error(e?.message || "Could not update apps folder");
                      } finally {
                        setSavingAppStorage(false);
                      }
                    }}
                  >
                    {savingAppStorage && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                    Save folder
                  </Button>
                  {appStorageSettings.is_custom && (
                    <Button
                      type="button"
                      variant="ghost"
                      disabled={savingAppStorage}
                      onClick={async () => {
                        setSavingAppStorage(true);
                        try {
                          const res = await api<any>("PATCH", "homestead/app-storage-settings", {
                            folder: "",
                          });
                          setAppStorageSettings(res || {});
                          setAppStorageFolder(res?.folder || "");
                          toast.success("Reset apps folder to default");
                        } catch (e: any) {
                          toast.error(e?.message || "Could not reset apps folder");
                        } finally {
                          setSavingAppStorage(false);
                        }
                      }}
                    >
                      Reset to default
                    </Button>
                  )}
                </div>

                {Array.isArray(appStorageSettings.skills) && appStorageSettings.skills.length > 0 && (
                  <div className="space-y-1.5 rounded-lg border border-border bg-muted/30 px-3.5 py-2.5">
                    <p className="text-xs font-medium text-foreground">
                      Included Agent Skills (<code className="font-mono">.agents/skills/</code> &amp;{" "}
                      <code className="font-mono">.claude/skills/</code>)
                    </p>
                    <div className="flex flex-wrap gap-1.5">
                      {appStorageSettings.skills.map((s: string) => (
                        <Badge key={s} variant="secondary" className="font-mono text-[11px]">
                          {s}
                        </Badge>
                      ))}
                    </div>
                  </div>
                )}
              </CardContent>
            </Card>
          )}

          {/* App registries */}
          <Card>
            <CardHeader className="pb-3">
              <CardTitle className="text-lg">App registries</CardTitle>
              <CardDescription>
                GitHub repositories your Homestead reads when browsing apps. You can add a family or
                friend group&apos;s repository here.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-3">
              {regSources.length > 0 ? (
                <div className="divide-y divide-border rounded-lg border border-border">
                  {regSources.map((repo) => (
                    <div key={repo} className="flex items-center justify-between gap-2 px-3.5 py-2">
                      <code className="text-xs font-mono">{repo}</code>
                      <Button
                        type="button"
                        size="sm"
                        variant="destructive"
                        onClick={() => saveRegistrySources(regSources.filter((r) => r !== repo))}
                      >
                        <Trash2 className="mr-1.5 size-3.5" />
                        Remove
                      </Button>
                    </div>
                  ))}
                </div>
              ) : (
                <p className="text-sm text-muted-foreground">No app registries configured.</p>
              )}

              <div className="flex flex-col gap-2 sm:flex-row">
                <Input
                  value={newRegSource}
                  onChange={(e) => setNewRegSource(e.target.value)}
                  placeholder="owner/repo (e.g. alice/homestead-apps)"
                  className="flex-1"
                />
                <Button
                  type="button"
                  variant="outline"
                  onClick={async () => {
                    const next = newRegSource.trim();
                    if (!next) return;
                    await saveRegistrySources([...regSources, next]);
                    setNewRegSource("");
                  }}
                >
                  <Plus className="mr-1.5 size-4" />
                  Add registry
                </Button>
              </div>
              {regError && (
                <Alert variant="destructive">
                  <AlertDescription>{regError}</AlertDescription>
                </Alert>
              )}
            </CardContent>
          </Card>
        </TabsContent>

        {/* ==================== BACKUPS TAB ==================== */}
        <TabsContent value="backups" className="space-y-6">
          <Card>
            <CardHeader className="pb-3">
              <CardTitle className="flex items-center gap-2 text-lg">
                <HardDrive className="size-4 text-primary" />
                Backups
              </CardTitle>
              <CardDescription>
                {backupSettings.recovery_key_set
                  ? `${backupSettings.last_backup_time ? `Last backup: ${when(backupSettings.last_backup_time)}. ` : "No backups yet. "}Your Homestead backs itself up every day, encrypted with your recovery key.`
                  : "Make a recovery key to turn on daily encrypted backups."}
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-5">
              {!backupSettings.recovery_key_set && (
                <Alert variant="destructive">
                  <AlertDescription>Make a recovery key to turn on backups.</AlertDescription>
                </Alert>
              )}

              {suggestedBackupFolders.length > 0 && (
                <div className="space-y-2">
                  <p className="text-xs text-muted-foreground">
                    Detected synced cloud folders (1-click off-site encrypted backups):
                  </p>
                  <div className="flex flex-wrap gap-2">
                    {suggestedBackupFolders.map((sf) => (
                      <Button
                        key={sf.path}
                        type="button"
                        size="sm"
                        variant="outline"
                        onClick={async () => {
                          try {
                            const res = await api<any>("PATCH", "homestead/backup-settings", {
                              folder: sf.path,
                              enabled: true,
                            });
                            setBackupFolder(res.folder || sf.path);
                            setBackupNotice(`Backups will now save to ${sf.name} (${res.folder || sf.path}).`);
                            toast.success(`Backup folder set to ${sf.name}`);
                          } catch (e: any) {
                            toast.error(e?.message || "Could not update backup folder");
                          }
                        }}
                      >
                        Use {sf.name}
                      </Button>
                    ))}
                  </div>
                </div>
              )}

              <div className="space-y-1.5">
                <Label htmlFor="backup-folder">Backup folder</Label>
                <Input
                  id="backup-folder"
                  value={backupFolder}
                  onChange={(e) => setBackupFolder(e.target.value)}
                />
                <p className="text-xs text-muted-foreground">
                  Any folder, such as an external drive or a synced folder. Backups are encrypted.
                </p>
              </div>

              <div className="flex flex-wrap gap-2">
                <Button
                  type="button"
                  variant="outline"
                  onClick={async () => {
                    try {
                      await api("PATCH", "homestead/backup-settings", { folder: backupFolder.trim() });
                      toast.success("Backup folder saved");
                    } catch (e: any) {
                      toast.error(e?.message || "Could not save backup folder");
                    }
                  }}
                >
                  Save folder
                </Button>
                {backupSettings.recovery_key_set && (
                  <Button
                    type="button"
                    disabled={backingUp}
                    onClick={async () => {
                      setBackingUp(true);
                      try {
                        await api("POST", "homestead:backup", {});
                        toast.success("Backup created");
                        loadAll(true);
                      } catch (e: any) {
                        toast.error(e?.message || "Backup failed");
                      } finally {
                        setBackingUp(false);
                      }
                    }}
                  >
                    {backingUp && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                    Back up now
                  </Button>
                )}
                <Button
                  type="button"
                  variant="outline"
                  onClick={async () => {
                    if (
                      backupSettings.recovery_key_set &&
                      !window.confirm("Make a new recovery key? Backups made before this need the old key.")
                    ) {
                      return;
                    }
                    try {
                      const r = await api<{ recovery_key: string }>("POST", "homestead:createRecoveryKey", {});
                      setNewRecoveryKey(r.recovery_key);
                      loadAll(true);
                    } catch (e: any) {
                      toast.error(e?.message || "Could not create recovery key");
                    }
                  }}
                >
                  <KeyRound className="mr-1.5 size-4" />
                  {backupSettings.recovery_key_set ? "Make a new recovery key" : "Make a recovery key"}
                </Button>
              </div>

              {backupNotice && (
                <Alert>
                  <AlertDescription>{backupNotice}</AlertDescription>
                </Alert>
              )}

              {newRecoveryKey && (
                <div className="space-y-2.5 rounded-lg border border-primary/30 bg-accent/40 p-4">
                  <p className="text-sm font-medium">
                    Your new recovery key. Write it down; it&apos;s shown only now.
                  </p>
                  <pre className="overflow-x-auto rounded-md border border-border bg-card p-3 font-mono text-sm">
                    {newRecoveryKey}
                  </pre>
                  <Button
                    type="button"
                    size="sm"
                    onClick={() => copyText(newRecoveryKey, "Recovery key copied")}
                  >
                    <Copy className="mr-1.5 size-3.5" />
                    Copy
                  </Button>
                </div>
              )}

              <Separator />

              <div className="space-y-3">
                <div className="space-y-1.5">
                  <Label htmlFor="verify-backup-key">Test latest backup</Label>
                  <Input
                    id="verify-backup-key"
                    type="password"
                    autoComplete="off"
                    value={verifyKey}
                    onChange={(e) => setVerifyKey(e.target.value)}
                    placeholder="Optional: paste recovery key to also test full decryption"
                  />
                  <p className="text-xs text-muted-foreground">
                    Leave empty to check the latest encrypted backup file header, or paste your recovery
                    key to test full decryption and database health without touching live data.
                  </p>
                </div>
                <Button
                  type="button"
                  variant="outline"
                  disabled={verifyingBackup}
                  onClick={async () => {
                    setVerifyingBackup(true);
                    setVerifyResult(null);
                    try {
                      const key = verifyKey.trim();
                      const r = await api<any>(
                        "POST",
                        "homestead:verifyBackup",
                        key ? { recovery_key: key } : {},
                      );
                      setVerifyResult(r);
                    } catch (e: any) {
                      setVerifyResult({ ok: false, detail: e?.message || "Backup check failed" });
                    } finally {
                      setVerifyingBackup(false);
                    }
                  }}
                >
                  {verifyingBackup && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                  Test latest backup
                </Button>
                {verifyResult && (
                  <Alert variant={verifyResult.ok ? "default" : "destructive"}>
                    <AlertTitle>
                      {verifyResult.ok
                        ? verifyResult.decrypted_ok
                          ? "Backup check passed (decrypted & database healthy)"
                          : "Backup file check passed"
                        : "Backup check failed"}
                    </AlertTitle>
                    <AlertDescription>
                      {verifyResult.backup_name && (
                        <span>
                          {verifyResult.backup_name}
                          {verifyResult.size_bytes
                            ? ` (${(verifyResult.size_bytes / 1048576).toFixed(2)} MB)`
                            : ""}
                        </span>
                      )}
                      {verifyResult.detail && <p>{verifyResult.detail}</p>}
                    </AlertDescription>
                  </Alert>
                )}
              </div>

              {backups.length > 0 && (
                <>
                  <Separator />
                  <div className="rounded-lg border border-border">
                    <Table>
                      <TableBody>
                        {backups.slice(0, 10).map((b) => (
                          <TableRow key={b.name}>
                            <TableCell>{when(b.create_time)}</TableCell>
                            <TableCell className="text-muted-foreground">
                              {(b.size_bytes / 1048576).toFixed(1)} MB
                            </TableCell>
                            <TableCell className="text-right">
                              <Button size="sm" variant="ghost" asChild>
                                <a href={`/v1/backups/${encodeURIComponent(b.name)}:download`}>
                                  <Download className="mr-1.5 size-3.5" />
                                  Download
                                </a>
                              </Button>
                            </TableCell>
                          </TableRow>
                        ))}
                      </TableBody>
                    </Table>
                  </div>
                </>
              )}
            </CardContent>
          </Card>
        </TabsContent>

        {/* ==================== AI & ASSISTANTS TAB ==================== */}
        <TabsContent value="ai" className="space-y-6">
          <AgentsSection
            isAdmin={isAdmin}
            connections={agentConnections}
            harnessInfo={harnessInfo}
            onReload={() => loadAll(true)}
          />

          <AgentTasksCard isAdmin={isAdmin} harnessInfo={harnessInfo} />

          {/* AI models */}
          <Card>
            <CardHeader className="pb-3">
              <CardTitle className="flex items-center gap-2 text-lg">
                <Sparkles className="size-4 text-primary" />
                AI models
              </CardTitle>
              <CardDescription>
                Your connected AI assistants (like Claude or ChatGPT) work on their own without configuring
                anything here. This setting powers smart features inside apps on your Homestead — like
                sorting groceries or reading receipts — and helps the steward word merge suggestions.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-4">
              {detectedLocalModels.length > 0 ? (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-primary/25 bg-accent/40 px-3.5 py-2.5 text-sm">
                  <strong>Detected on this computer — no API key needed</strong>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={() => {
                      const first = detectedLocalModels[0];
                      const firstVision = detectedLocalModels.find((m) => m.vision);
                      if (first) {
                        const v = `local||${first.kind}||${first.baseUrl}||${first.name}`;
                        setFastTier(v);
                        setSmartTier(v);
                      }
                      if (firstVision) {
                        setVisionTier(
                          `local||${firstVision.kind}||${firstVision.baseUrl}||${firstVision.name}`,
                        );
                      }
                      toast.success("Selected detected local models");
                    }}
                  >
                    Auto-pick detected local models
                  </Button>
                </div>
              ) : (
                <p className="text-sm text-muted-foreground">
                  No local models detected on this computer (Ollama or LM Studio). Apps work normally
                  without AI, or you can install Ollama for private in-app AI with no API key.
                </p>
              )}

              <div className="grid gap-3">
                <div className="space-y-1.5">
                  <Label htmlFor="ai-tier-fast">Fast tier (tagging, sorting, steward wording)</Label>
                  <select
                    id="ai-tier-fast"
                    value={fastTier}
                    onChange={(e) => setFastTier(e.target.value)}
                    className="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs"
                  >
                    {renderTierOptions("fast").map((o) => (
                      <option key={o.value} value={o.value}>
                        {o.label}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="space-y-1.5">
                  <Label htmlFor="ai-tier-smart">Smart tier (drafting, complex extraction)</Label>
                  <select
                    id="ai-tier-smart"
                    value={smartTier}
                    onChange={(e) => setSmartTier(e.target.value)}
                    className="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs"
                  >
                    {renderTierOptions("smart").map((o) => (
                      <option key={o.value} value={o.value}>
                        {o.label}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="space-y-1.5">
                  <Label htmlFor="ai-tier-vision">Vision tier (scanned receipts, photos, PDFs)</Label>
                  <select
                    id="ai-tier-vision"
                    value={visionTier}
                    onChange={(e) => setVisionTier(e.target.value)}
                    className="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs"
                  >
                    {renderTierOptions("vision").map((o) => (
                      <option key={o.value} value={o.value}>
                        {o.label}
                      </option>
                    ))}
                  </select>
                </div>
              </div>

              <div className="flex flex-wrap gap-2">
                <Button
                  type="button"
                  onClick={async () => {
                    setAiTestResult(null);
                    try {
                      const payload = computeAiPayloadFromPickers();
                      await api("PATCH", "homestead/ai-settings", payload);
                      toast.success("AI model settings saved");
                      loadAll(true);
                    } catch (e: any) {
                      toast.error(e?.message || "Could not save AI model settings");
                    }
                  }}
                >
                  Save AI models
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  disabled={testingAi}
                  onClick={async () => {
                    setTestingAi(true);
                    setAiTestResult(null);
                    try {
                      const testTier = fastTier !== "off" ? "fast" : smartTier !== "off" ? "smart" : "vision";
                      const r = await api<any>("POST", "homestead/ai-settings:test", { tier: testTier });
                      setAiTestResult(r);
                    } catch (e: any) {
                      setAiTestResult({ ok: false, error: e?.message || "Could not reach the configured AI model." });
                    } finally {
                      setTestingAi(false);
                    }
                  }}
                >
                  {testingAi && <Loader2 className="mr-1.5 size-4 animate-spin" />}
                  Test
                </Button>
              </div>

              {aiTestResult && (
                <Alert variant={aiTestResult.ok ? "default" : "destructive"}>
                  <AlertTitle>
                    {aiTestResult.ok
                      ? `AI test passed (${aiTestResult.model || aiTestResult.tier})`
                      : "AI test failed"}
                  </AlertTitle>
                  <AlertDescription>
                    {aiTestResult.ok
                      ? `Tier: ${aiTestResult.tier} · Provider: ${aiTestResult.provider_kind} · ${aiTestResult.latency_ms} ms`
                      : aiTestResult.error || "Could not reach the configured AI model."}
                  </AlertDescription>
                </Alert>
              )}

              {/* Manual local model address */}
              <Collapsible>
                <CollapsibleTrigger asChild>
                  <Button type="button" variant="ghost" size="sm" className="gap-1.5 px-2 text-xs text-muted-foreground">
                    <ChevronDown className="size-3.5" />
                    Manual local model address
                  </Button>
                </CollapsibleTrigger>
                <CollapsibleContent className="mt-2 space-y-3 rounded-lg border border-border bg-muted/30 p-4">
                  <div className="grid gap-3 sm:grid-cols-2">
                    <div className="space-y-1.5">
                      <Label htmlFor="local-kind">Local runtime</Label>
                      <select
                        id="local-kind"
                        value={localKind}
                        onChange={(e) => setLocalKind(e.target.value)}
                        className="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs"
                      >
                        <option value="ollama">Ollama</option>
                        <option value="lm_studio">LM Studio</option>
                        <option value="openai_compat">OpenAI-compatible</option>
                      </select>
                    </div>
                    <div className="space-y-1.5">
                      <Label htmlFor="local-url">Model address (this computer or home network)</Label>
                      <Input
                        id="local-url"
                        value={localUrl}
                        onChange={(e) => setLocalUrl(e.target.value)}
                        placeholder="http://127.0.0.1:11434"
                      />
                    </div>
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="manual-local-model">Model name for Fast tier</Label>
                    <Input
                      id="manual-local-model"
                      value={manualLocalModel}
                      onChange={(e) => setManualLocalModel(e.target.value)}
                      placeholder="e.g. llama3.2"
                    />
                  </div>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={async () => {
                      if (!localUrl.trim() || !manualLocalModel.trim()) {
                        toast.error("Enter both a local address and a model name.");
                        return;
                      }
                      try {
                        await api("PATCH", "homestead/ai-settings", {
                          mode: aiSettings?.mode === "cloud" || aiSettings?.mode === "hybrid" ? "hybrid" : "local",
                          local_provider: { kind: localKind, base_url: localUrl.trim() },
                          tiers: { fast: { provider: "local", model: manualLocalModel.trim() } },
                        });
                        toast.success("Local address saved");
                        loadAll(true);
                      } catch (e: any) {
                        toast.error(e?.message || "Could not save local address");
                      }
                    }}
                  >
                    Save local address
                  </Button>
                </CollapsibleContent>
              </Collapsible>

              {/* Cloud AI provider (collapsible) */}
              <Collapsible open={cloudOpen} onOpenChange={setCloudOpen}>
                <CollapsibleTrigger asChild>
                  <Button type="button" variant="ghost" size="sm" className="gap-1.5 px-2 text-xs text-muted-foreground">
                    <ChevronDown className="size-3.5" />
                    Cloud AI: OpenAI (ChatGPT / API), Claude, or Gemini
                  </Button>
                </CollapsibleTrigger>
                <CollapsibleContent className="mt-2 space-y-4 rounded-lg border border-border bg-muted/30 p-4">
                  <p className="text-xs text-muted-foreground">
                    Optional. Credentials stay in a local 0600 file on this computer and are never included
                    in backups or shared with apps.
                  </p>

                  <div className="space-y-1.5">
                    <Label htmlFor="cloud-kind">Cloud provider</Label>
                    <select
                      id="cloud-kind"
                      value={cloudKind}
                      onChange={(e) => setCloudKind(e.target.value)}
                      className="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs"
                    >
                      <option value="openai">OpenAI (ChatGPT / API)</option>
                      <option value="anthropic">Claude (Anthropic)</option>
                      <option value="gemini">Gemini (Google)</option>
                      <option value="openai_compat">Custom OpenAI-compatible</option>
                    </select>
                  </div>

                  {cloudKind === "openai" && (
                    <div className="space-y-1.5">
                      <Label htmlFor="openai-auth-mode">OpenAI sign-in method</Label>
                      <select
                        id="openai-auth-mode"
                        value={openaiAuthMode}
                        onChange={(e) => setOpenaiAuthMode(e.target.value)}
                        className="flex h-9 w-full rounded-md border border-input bg-background px-3 py-1 text-sm shadow-xs"
                      >
                        <option value="chatgpt_signin">
                          Continue with ChatGPT (Plus / Pro plan — no API key)
                        </option>
                        <option value="api_key">OpenAI API key</option>
                      </select>
                    </div>
                  )}

                  {cloudKind === "openai" && effectiveCloudAuthMode === "chatgpt_signin" ? (
                    <div className="space-y-3">
                      {siwc.connected ? (
                        <div className="space-y-2.5 rounded-lg border border-border bg-card p-3.5 text-sm">
                          <div className="flex flex-wrap items-center gap-2">
                            <strong>{siwc.active_profile?.email || "ChatGPT account connected"}</strong>
                            <Badge variant={siwc.sharing_enabled ? "default" : "secondary"}>
                              {siwc.sharing_enabled ? "Using ChatGPT plan" : "Plan usage off"}
                            </Badge>
                          </div>
                          <p className="text-xs text-muted-foreground">
                            {siwc.sharing_enabled
                              ? "Eligible AI requests run through OpenAI's official Responses API using your ChatGPT Plus or Pro plan allowance."
                              : "You signed in, but 'Use your ChatGPT plan' was not enabled. Click Enable plan usage below or switch to an OpenAI API key."}
                          </p>
                          <div className="flex flex-wrap gap-2">
                            {!siwc.sharing_enabled ? (
                              <Button
                                type="button"
                                size="sm"
                                onClick={() =>
                                  startChatGptSignIn({
                                    profile_id: siwc.active_profile?.client_id,
                                    force_consent: true,
                                  })
                                }
                              >
                                Enable plan usage
                              </Button>
                            ) : (
                              <Button
                                type="button"
                                size="sm"
                                variant="outline"
                                onClick={() => loadCloudModels("openai", "chatgpt_signin")}
                              >
                                Load ChatGPT models
                              </Button>
                            )}
                            <Button size="sm" variant="outline" asChild>
                              <a
                                href={siwc.manage_usage_url || "https://chatgpt.com/#settings/Usage"}
                                target="_blank"
                                rel="noopener noreferrer"
                              >
                                Manage usage
                                <ExternalLink className="ml-1.5 size-3.5" />
                              </a>
                            </Button>
                            <Button
                              type="button"
                              size="sm"
                              variant="outline"
                              onClick={() => startChatGptSignIn({ new_profile: true })}
                            >
                              Add account
                            </Button>
                            <Button
                              type="button"
                              size="sm"
                              variant="destructive"
                              onClick={async () => {
                                try {
                                  await api("POST", "homestead/ai-settings/openai-signin:signOut", {});
                                  toast.success("Signed out of ChatGPT");
                                  loadAll(true);
                                } catch (e: any) {
                                  toast.error(e?.message || "Could not sign out");
                                }
                              }}
                            >
                              Sign out
                            </Button>
                          </div>
                          {Array.isArray(siwc.profiles) && siwc.profiles.length > 1 && (
                            <div className="flex flex-wrap items-center gap-1.5 pt-1">
                              <span className="text-xs text-muted-foreground">Switch account:</span>
                              {siwc.profiles.map((p: any) => (
                                <Button
                                  key={p.client_id}
                                  type="button"
                                  size="sm"
                                  variant="outline"
                                  disabled={Boolean(p.active)}
                                  onClick={async () => {
                                    await api("POST", "homestead/ai-settings/openai-signin:select", {
                                      client_id: p.client_id,
                                    });
                                    loadAll(true);
                                  }}
                                >
                                  {p.email || p.client_id}
                                </Button>
                              ))}
                            </div>
                          )}
                        </div>
                      ) : (
                        <div className="space-y-2 rounded-lg border border-border bg-card p-3.5 text-sm">
                          <strong>Connect your ChatGPT Plus or Pro plan</strong>
                          <p className="text-xs text-muted-foreground">
                            Uses OpenAI&apos;s official open-source Sign in with ChatGPT flow—no API key
                            needed. You control Homestead&apos;s weekly usage cap in ChatGPT Settings.
                          </p>
                          <Button type="button" size="sm" onClick={() => startChatGptSignIn({})}>
                            Continue with ChatGPT
                          </Button>
                        </div>
                      )}

                      {siwcStatus.state === "starting" && (
                        <p className="text-xs text-muted-foreground">{siwcStatus.message}</p>
                      )}
                      {siwcStatus.state === "waiting" && (
                        <Alert>
                          <AlertTitle>Finish signing in with ChatGPT in the browser tab</AlertTitle>
                          <AlertDescription className="space-y-1">
                            <p>
                              Allow &lsquo;Use your ChatGPT plan&rsquo; when prompted. Homestead is waiting
                              for the local callback…
                            </p>
                            {siwcStatus.url && (
                              <a
                                href={siwcStatus.url}
                                target="_blank"
                                rel="noopener noreferrer"
                                className="font-medium text-primary underline underline-offset-4"
                              >
                                Open ChatGPT sign-in tab again
                              </a>
                            )}
                          </AlertDescription>
                        </Alert>
                      )}
                      {siwcStatus.state === "error" && siwcStatus.message && (
                        <Alert variant="destructive">
                          <AlertDescription>{siwcStatus.message}</AlertDescription>
                        </Alert>
                      )}
                    </div>
                  ) : (
                    <div className="space-y-3">
                      <div className="space-y-1.5">
                        <Label htmlFor="cloud-api-key">
                          {cloudKind === "openai"
                            ? "OpenAI API key"
                            : cloudKind === "anthropic"
                              ? "Anthropic API key"
                              : cloudKind === "gemini"
                                ? "Gemini API key (Google AI Studio)"
                                : "API key"}
                        </Label>
                        <Input
                          id="cloud-api-key"
                          type="password"
                          autoComplete="off"
                          value={cloudApiKey}
                          onChange={(e) => setCloudApiKey(e.target.value)}
                          placeholder={
                            hasSavedCloudKey ? "Saved (leave blank to keep)" : "Paste your provider API key"
                          }
                        />
                        <p className="text-xs text-muted-foreground">
                          {hasSavedCloudKey
                            ? "A key is saved in local 0600 storage. Leave blank to keep it."
                            : "Stored only on this computer (0600); never included in backups or shared with apps."}
                        </p>
                      </div>

                      {cloudKind === "anthropic" && (
                        <p className="text-xs text-muted-foreground">
                          Have Claude Pro or Max? Connect Claude Desktop or Claude Code via MCP above to
                          use your subscription—Anthropic requires an API key for background in-app AI.
                        </p>
                      )}
                      {cloudKind === "gemini" && (
                        <p className="text-xs text-muted-foreground">
                          Using Gemini CLI? Connect it via MCP or ACP—Google requires a Gemini API key
                          (free tier available) for background in-app AI.
                        </p>
                      )}

                      {cloudKind === "openai" && (
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          onClick={() => {
                            setCloudFastModel("gpt-4o-mini");
                            setCloudSmartModel("gpt-4o");
                            setCloudVisionModel("gpt-4o");
                          }}
                        >
                          Use OpenAI defaults (gpt-4o-mini / gpt-4o)
                        </Button>
                      )}
                      {cloudKind === "anthropic" && (
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          onClick={() => {
                            setCloudFastModel("claude-haiku-4-5");
                            setCloudSmartModel("claude-sonnet-4-6");
                            setCloudVisionModel("claude-sonnet-4-6");
                          }}
                        >
                          Use Claude defaults (Haiku 4.5 / Sonnet 4.6)
                        </Button>
                      )}
                      {cloudKind === "gemini" && (
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          onClick={() => {
                            setCloudFastModel("gemini-2.5-flash");
                            setCloudSmartModel("gemini-2.5-pro");
                            setCloudVisionModel("gemini-2.5-flash");
                          }}
                        >
                          Use Gemini defaults (2.5 Flash / 2.5 Pro)
                        </Button>
                      )}

                      {cloudKind === "openai_compat" ? (
                        <div className="space-y-1.5">
                          <Label htmlFor="cloud-base-url">Custom endpoint URL</Label>
                          <Input
                            id="cloud-base-url"
                            value={cloudBaseUrl}
                            onChange={(e) => setCloudBaseUrl(e.target.value)}
                            placeholder="Optional custom address (leave empty for default)"
                          />
                        </div>
                      ) : (
                        <Collapsible>
                          <CollapsibleTrigger asChild>
                            <Button
                              type="button"
                              variant="ghost"
                              size="sm"
                              className="gap-1.5 px-2 text-xs text-muted-foreground"
                            >
                              <ChevronDown className="size-3.5" />
                              Custom endpoint URL (optional)
                            </Button>
                          </CollapsibleTrigger>
                          <CollapsibleContent className="mt-2 space-y-1.5">
                            <Label htmlFor="cloud-base-url-opt">Endpoint URL</Label>
                            <Input
                              id="cloud-base-url-opt"
                              value={cloudBaseUrl}
                              onChange={(e) => setCloudBaseUrl(e.target.value)}
                              placeholder="Optional custom address (leave empty for default)"
                            />
                          </CollapsibleContent>
                        </Collapsible>
                      )}
                    </div>
                  )}

                  {cloudSuggestions.length > 0 && (
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="text-xs text-muted-foreground">Quick pick:</span>
                      {cloudSuggestions.slice(0, 6).map((m: any) => (
                        <Button
                          key={m.id}
                          type="button"
                          size="sm"
                          variant="outline"
                          className="h-7 px-2.5 text-xs"
                          onClick={() => {
                            const id = m.id;
                            if (cloudKind === "openai" && effectiveCloudAuthMode === "chatgpt_signin") {
                              setCloudFastModel(id);
                              setCloudSmartModel(id);
                              setCloudVisionModel(id);
                            } else {
                              if (m.tier === "fast" || !cloudFastModel.trim()) setCloudFastModel(id);
                              if (m.tier === "smart" || !cloudSmartModel.trim()) setCloudSmartModel(id);
                              if (!cloudVisionModel.trim()) setCloudVisionModel(id);
                            }
                          }}
                        >
                          {m.display_name || m.id}
                        </Button>
                      ))}
                    </div>
                  )}

                  <div className="grid gap-3">
                    <div className="space-y-1.5">
                      <Label htmlFor="cloud-fast">Fast tier cloud model (optional)</Label>
                      <Input
                        id="cloud-fast"
                        value={cloudFastModel}
                        onChange={(e) => setCloudFastModel(e.target.value)}
                        placeholder="e.g. gpt-4o-mini, claude-haiku-4-5, or gemini-2.5-flash"
                      />
                    </div>
                    <div className="space-y-1.5">
                      <Label htmlFor="cloud-smart">Smart tier cloud model (optional)</Label>
                      <Input
                        id="cloud-smart"
                        value={cloudSmartModel}
                        onChange={(e) => setCloudSmartModel(e.target.value)}
                        placeholder="e.g. gpt-4o, claude-sonnet-4-6, or gemini-2.5-pro"
                      />
                    </div>
                    <div className="space-y-1.5">
                      <Label htmlFor="cloud-vision">Vision tier cloud model (optional)</Label>
                      <Input
                        id="cloud-vision"
                        value={cloudVisionModel}
                        onChange={(e) => setCloudVisionModel(e.target.value)}
                        placeholder="e.g. gpt-4o, claude-sonnet-4-6, or gemini-2.5-flash"
                      />
                    </div>
                  </div>

                  <Button
                    type="button"
                    size="sm"
                    onClick={async () => {
                      try {
                        const cloudProvider: any = {
                          kind: cloudKind,
                          auth_mode: effectiveCloudAuthMode,
                        };
                        if (cloudBaseUrl.trim()) cloudProvider.base_url = cloudBaseUrl.trim();
                        if (effectiveCloudAuthMode === "api_key" && cloudApiKey.trim()) {
                          cloudProvider.api_key = cloudApiKey.trim();
                        }
                        const tiers: any = {};
                        if (cloudFastModel.trim()) tiers.fast = { provider: "cloud", model: cloudFastModel.trim() };
                        if (cloudSmartModel.trim()) tiers.smart = { provider: "cloud", model: cloudSmartModel.trim() };
                        if (cloudVisionModel.trim()) tiers.vision = { provider: "cloud", model: cloudVisionModel.trim() };
                        const keepLocal =
                          fastTier.startsWith("local||") ||
                          smartTier.startsWith("local||") ||
                          visionTier.startsWith("local||");
                        await api("PATCH", "homestead/ai-settings", {
                          mode: keepLocal ? "hybrid" : "cloud",
                          cloud_provider: cloudProvider,
                          tiers,
                        });
                        setCloudApiKey("");
                        toast.success("Cloud provider saved");
                        loadAll(true);
                      } catch (e: any) {
                        toast.error(e?.message || "Could not save cloud provider");
                      }
                    }}
                  >
                    Save cloud provider
                  </Button>
                </CollapsibleContent>
              </Collapsible>
            </CardContent>
          </Card>

          {/* The steward */}
          <Card>
            <CardHeader className="pb-3">
              <CardTitle className="text-lg">The steward</CardTitle>
              <CardDescription>
                The steward looks for duplicate records every six hours and suggests merges. Nothing
                changes until you approve. When a Fast AI model is configured above, it words suggestions
                in plain language; otherwise it uses rules only.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-4">
              <div className="flex items-center gap-3">
                <Switch
                  id="steward-enabled"
                  checked={stewardEnabled}
                  onCheckedChange={setStewardEnabled}
                />
                <Label htmlFor="steward-enabled">Look for duplicates</Label>
              </div>

              <div className="flex flex-wrap gap-2">
                <Button
                  type="button"
                  variant="outline"
                  onClick={async () => {
                    try {
                      await api("PATCH", "homestead/steward-settings", { enabled: stewardEnabled });
                      setStewardSettings({ ...stewardSettings, enabled: stewardEnabled });
                      toast.success("Steward settings saved");
                    } catch (e: any) {
                      toast.error(e?.message || "Could not save steward settings");
                    }
                  }}
                >
                  Save steward settings
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  onClick={async () => {
                    try {
                      const r = await api<{ proposed?: any[] }>("POST", "homestead:runSteward", {});
                      const count = Array.isArray(r.proposed) ? r.proposed.length : 0;
                      setStewardResult({ count });
                      refreshBadges();
                    } catch (e: any) {
                      toast.error(e?.message || "Could not run steward");
                    }
                  }}
                >
                  Look now
                </Button>
              </div>

              {stewardResult && (
                <p className="text-sm text-foreground">
                  {stewardResult.count > 0 ? (
                    <>
                      Suggested {stewardResult.count} merge{stewardResult.count === 1 ? "" : "s"}.{" "}
                      <a href="#/proposals" className="font-medium text-primary underline underline-offset-4">
                        Review
                      </a>
                    </>
                  ) : (
                    "Nothing new to suggest."
                  )}
                </p>
              )}
            </CardContent>
          </Card>
        </TabsContent>

        {/* ==================== SECURITY & ACTIVITY TAB ==================== */}
        <TabsContent value="security" className="space-y-6">
          {/* Passkeys & Recovery key quick card */}
          <Card>
            <CardHeader className="pb-3">
              <CardTitle className="flex items-center gap-2 text-lg">
                <ShieldCheck className="size-4 text-primary" />
                Passkeys &amp; Recovery key
              </CardTitle>
              <CardDescription>
                Use passkeys (Face ID, Touch ID, or a security key) for passwordless sign-in and
                confirming sensitive actions.
              </CardDescription>
            </CardHeader>
            <CardContent className="flex flex-wrap items-center gap-3">
              {meId && typeof window !== "undefined" && "PublicKeyCredential" in window && (
                <Button
                  type="button"
                  disabled={registeringPasskey}
                  onClick={async () => {
                    setRegisteringPasskey(true);
                    try {
                      await registerPasskey(meId);
                      toast.success("Passkey added for this device");
                      loadAll(true);
                    } catch (e: any) {
                      toast.error(e?.message || "Could not register passkey");
                    } finally {
                      setRegisteringPasskey(false);
                    }
                  }}
                >
                  {registeringPasskey ? (
                    <Loader2 className="mr-1.5 size-4 animate-spin" />
                  ) : (
                    <Fingerprint className="mr-1.5 size-4" />
                  )}
                  Add passkey on this device
                </Button>
              )}
              <Button type="button" variant="outline" onClick={() => handleTabChange("backups")}>
                <KeyRound className="mr-1.5 size-4" />
                {backupSettings.recovery_key_set ? "Manage recovery key" : "Set up recovery key"}
              </Button>
            </CardContent>
          </Card>

          {/* 7-day access log */}
          <div className="space-y-3">
            <h2 className="text-lg font-semibold tracking-tight">What apps and guests used this week</h2>
            {accessLog.length > 0 ? (
              <Card>
                <CardContent className="p-0">
                  <Table>
                    <TableHeader>
                      <TableRow>
                        <TableHead>Day</TableHead>
                        <TableHead>Who</TableHead>
                        <TableHead>What</TableHead>
                        <TableHead>Read</TableHead>
                        <TableHead>Changed</TableHead>
                      </TableRow>
                    </TableHeader>
                    <TableBody>
                      {accessLog.slice(0, 50).map((a, idx) => (
                        <TableRow key={`${a.day}-${a.principal}-${a.collection}-${idx}`}>
                          <TableCell>{a.day}</TableCell>
                          <TableCell>{a.principal}</TableCell>
                          <TableCell>{title(a.collection)}</TableCell>
                          <TableCell>{a.reads}</TableCell>
                          <TableCell>{a.writes}</TableCell>
                        </TableRow>
                      ))}
                    </TableBody>
                  </Table>
                </CardContent>
              </Card>
            ) : (
              <EmptyState
                icon="📊"
                title="No recent app activity"
                detail="When family apps or guests read or change data, a 7-day summary will appear here."
              />
            )}
          </div>

          {/* Auth events / Audit log */}
          <div className="space-y-3">
            <h2 className="text-lg font-semibold tracking-tight">Sign-ins and access changes</h2>
            {authEvents.length > 0 ? (
              <Card>
                <CardContent className="p-0">
                  <Table>
                    <TableBody>
                      {authEvents.slice(0, 50).map((e, idx) => (
                        <TableRow key={`${e.create_time}-${e.actor}-${idx}`}>
                          <TableCell className="text-muted-foreground">{when(e.create_time)}</TableCell>
                          <TableCell>{e.actor}</TableCell>
                          <TableCell>{words(String(e.action || "").replace(".", " "))}</TableCell>
                          <TableCell>{e.target}</TableCell>
                        </TableRow>
                      ))}
                    </TableBody>
                  </Table>
                </CardContent>
              </Card>
            ) : (
              <EmptyState
                icon="🔒"
                title="No sign-in events yet"
                detail="Sign-ins, passkey additions, and access changes are logged here."
              />
            )}
          </div>
        </TabsContent>
      </Tabs>
    </div>
  );
}

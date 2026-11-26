import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import {
  Check,
  Copy,
  ExternalLink,
  Loader2,
  RefreshCw,
  Send,
  Sparkles,
  Square,
  X,
  XCircle,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when, words } from "@/lib/format";
import { cn } from "@/lib/utils";
import { useHomestead } from "../context/HomesteadContext";
import {
  AgentConnectPanel,
  type AgentHarnessInfo,
  type AgentHarnessesResponse,
} from "../components/AgentConnectPanel";
import { PageHeader } from "@/components/shared/page-header";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Table, TableBody, TableCell, TableRow } from "@/components/ui/table";
import { Skeleton } from "@/components/ui/skeleton";

export interface AgentRunEvent {
  seq?: number;
  kind?: string;
  tool?: string;
  status?: string;
  text?: string;
  [key: string]: any;
}

export interface AgentRunMessage {
  role: "user" | "assistant" | string;
  text: string;
}

export interface AgentRun {
  id: string;
  harness: string;
  state: string;
  task_id?: string;
  app_id?: string;
  interactive?: boolean;
  sandbox_id?: string;
  preview_app_id?: string;
  output?: string;
  error?: string;
  create_time?: string;
  messages?: AgentRunMessage[];
  proposals?: string[];
  preview_urls?: string[];
  events?: AgentRunEvent[];
  [key: string]: any;
}

export type AgentHarness = AgentHarnessInfo;

export function promptForAgentTask(task: { id?: string; title?: string }): string {
  const id = task.id || "";
  const titleText = task.title || "this task";
  return `Please connect to my Homestead MCP server and call list_agent_tasks to inspect task ${id} ("${titleText}"). Claim it with claim_agent_task, review the schema and context, build or propose the right change in a sandbox, and finish by calling complete_agent_task linked to your proposal.`;
}

export function taskKindLabel(kind?: string): string {
  const map: Record<string, string> = {
    build_app: "Build app",
    change_app: "Change app",
    remix_app: "Remix app",
    mesh_schemas: "Connect apps",
    schema_migration: "Schema migration",
    custom: "Request",
  };
  return (kind && map[kind]) || words(String(kind || "task"));
}

export function harnessDisplayName(id?: string): string {
  const map: Record<string, string> = {
    chatgpt: "ChatGPT",
    codex: "OpenAI Codex",
    gemini: "Google Gemini CLI",
    claude: "Claude",
  };
  return (id && map[id]) || words(String(id || "assistant"));
}

export function runStateLabel(st?: string): string {
  const map: Record<string, string> = {
    starting: "Starting…",
    running: "Running…",
    waiting: "Waiting for reply",
    succeeded: "Done",
    failed: "Failed",
    cancelled: "Cancelled",
  };
  return (st && map[st]) || words(String(st || "running"));
}

export function runStateBadgeVariant(st?: string): "default" | "secondary" | "destructive" | "outline" {
  if (st === "succeeded") return "default";
  if (st === "failed") return "destructive";
  if (st === "cancelled") return "outline";
  return "secondary";
}

export function isTerminalRunState(st?: string): boolean {
  return st === "succeeded" || st === "failed" || st === "cancelled";
}

export function studioMilestoneForTool(toolName?: string): { key: string; label: string } | null {
  const t = String(toolName || "").toLowerCase();
  if (t.includes("describe_homestead") || t.includes("list_schemas")) return { key: "schemas", label: "Checked schemas" };
  if (t.includes("get_app_files") || t.includes("get_registry_app_files") || t.includes("get_example")) return { key: "source", label: "Read app code" };
  if (t.includes("create_sandbox")) return { key: "sandbox", label: "Created sandbox" };
  if (t.includes("sandbox_install") || t.includes("sandbox_patch_files")) return { key: "install", label: "Updated sandbox" };
  if (t.includes("sandbox_preview") || t.includes("sandbox_call")) return { key: "verify", label: "Tested in sandbox" };
  if (t.includes("validate_app")) return { key: "validate", label: "Checked with steward" };
  if (t.includes("propose_app") || t.includes("propose_binding")) return { key: "propose", label: "Submitted proposal" };
  return null;
}

function liveToolActivityLabel(toolName?: string): string {
  const t = String(toolName || "").toLowerCase();
  if (t.includes("read_docs")) return "Reading Homestead guide…";
  if (t.includes("describe_homestead") || t.includes("list_schemas")) return "Checking household schemas…";
  if (t.includes("get_example")) return "Inspecting starter example…";
  if (t.includes("get_app_files") || t.includes("get_registry_app_files")) return "Reading app source files…";
  if (t.includes("create_sandbox")) return "Creating sandbox…";
  if (t.includes("sandbox_install")) return "Installing draft in sandbox…";
  if (t.includes("sandbox_patch_files")) return "Updating sandbox files…";
  if (t.includes("sandbox_preview")) return "Generating live preview…";
  if (t.includes("sandbox_call") || t.includes("sandbox_run_handler")) return "Testing in sandbox…";
  if (t.includes("validate_app")) return "Checking with steward…";
  if (t.includes("propose_app") || t.includes("propose_binding") || t === "propose") return "Submitting proposal…";
  return toolName ? `Running ${toolName}…` : "Working…";
}

export async function streamAgentRun(
  runId: string,
  { onEvent, signal }: { onEvent: (evKind: string, data: any) => void; signal?: AbortSignal },
) {
  const res = await fetch(`/v1/agent-runs/${encodeURIComponent(runId)}/stream`, {
    method: "GET",
    credentials: "same-origin",
    headers: { "X-Homestead-Request": "1", Accept: "text/event-stream" },
    signal,
  });
  if (!res.ok || !res.body) {
    throw new Error(`Could not stream run (${res.status})`);
  }
  const reader = res.body.getReader();
  const dec = new TextDecoder();
  let buf = "";
  let curEvent = "message";
  let curData: string[] = [];

  const flush = () => {
    if (!curData.length) return;
    const raw = curData.join("\n");
    curData = [];
    let parsed: any = raw;
    try {
      parsed = JSON.parse(raw);
    } catch {
      // keep raw text
    }
    onEvent(curEvent, parsed);
    curEvent = "message";
  };

  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    buf += dec.decode(value, { stream: true });
    let idx: number;
    while ((idx = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, idx).replace(/\r$/, "");
      buf = buf.slice(idx + 1);
      if (line === "") {
        flush();
      } else if (line.startsWith("event:")) {
        curEvent = line.slice(6).trim() || "message";
      } else if (line.startsWith("data:")) {
        curData.push(line.slice(5).trimStart());
      }
    }
  }
  flush();
}

async function copyToClipboard(text: string, label = "Copied to clipboard") {
  try {
    await navigator.clipboard.writeText(text);
    toast.success(label);
  } catch {
    window.prompt("Copy this:", text);
  }
}

export function AgentRunCard({
  initialRun,
  onFinished,
}: {
  initialRun: AgentRun;
  onFinished?: (finalRun: AgentRun) => void;
}) {
  const [runState, setRunState] = useState(initialRun.state);
  const [output, setOutput] = useState(initialRun.output || "");
  const [error, setError] = useState(initialRun.error || "");
  const [proposals, setProposals] = useState<string[]>(
    Array.isArray(initialRun.proposals) ? [...initialRun.proposals] : [],
  );
  const [previewUrls, setPreviewUrls] = useState<string[]>(
    Array.isArray(initialRun.preview_urls) ? [...initialRun.preview_urls] : [],
  );
  const [toolChips, setToolChips] = useState<string[]>(() => {
    const chips: string[] = [];
    for (const ev of initialRun.events || []) {
      if (ev.kind === "tool" && ev.tool) {
        chips.push(ev.status ? `${ev.tool} (${ev.status})` : ev.tool);
      } else if (ev.kind === "permission" && ev.text) {
        chips.push(ev.text);
      }
    }
    return chips.slice(-16);
  });
  const [cancelling, setCancelling] = useState(false);
  const outputRef = useRef<HTMLPreElement>(null);
  const onFinishedRef = useRef(onFinished);
  onFinishedRef.current = onFinished;

  useEffect(() => {
    if (outputRef.current) {
      outputRef.current.scrollTop = outputRef.current.scrollHeight;
    }
  }, [output]);

  useEffect(() => {
    if (isTerminalRunState(initialRun.state)) return;
    const ac = new AbortController();
    let seenSeq = (initialRun.events || []).reduce((m, e) => Math.max(m, e.seq || 0), 0);

    streamAgentRun(initialRun.id, {
      signal: ac.signal,
      onEvent: (evKind, data) => {
        if (data && typeof data === "object" && typeof data.seq === "number") {
          if (data.seq <= seenSeq) return;
          seenSeq = data.seq;
        }
        if (evKind === "delta" && data?.text) {
          setOutput((prev) => prev + data.text);
        } else if (evKind === "tool" && data?.tool) {
          const text = data.status ? `${data.tool} (${data.status})` : data.tool;
          setToolChips((prev) => [...prev, text].slice(-16));
        } else if (evKind === "permission" && data?.text) {
          setToolChips((prev) => [...prev, data.text].slice(-16));
        } else if (evKind === "status" && data?.status) {
          setRunState(data.status);
        } else if (evKind === "done" || evKind === "error" || evKind === "snapshot") {
          const nextState =
            data?.detail?.state ||
            data?.state ||
            data?.status ||
            (evKind === "error" ? "failed" : "succeeded");
          setRunState(nextState);
          const errText = data?.detail?.error || data?.error || (evKind === "error" ? data?.text : null);
          if (errText) setError(errText);
          const props: string[] = data?.detail?.proposals || data?.proposals || [];
          const prevs: string[] = data?.detail?.preview_urls || data?.preview_urls || [];
          if (props.length) {
            setProposals((prev) => {
              const next = [...prev];
              for (const p of props) if (!next.includes(p)) next.push(p);
              return next;
            });
          }
          if (prevs.length) {
            setPreviewUrls((prev) => {
              const next = [...prev];
              for (const u of prevs) if (!next.includes(u)) next.push(u);
              return next;
            });
          }

          api<AgentRun>("GET", `agent-runs/${encodeURIComponent(initialRun.id)}`)
            .then((finalRun) => {
              if (!finalRun) return;
              if (finalRun.proposals?.length) {
                setProposals((prev) => {
                  const next = [...prev];
                  for (const p of finalRun.proposals!) if (!next.includes(p)) next.push(p);
                  return next;
                });
              }
              if (finalRun.preview_urls?.length) {
                setPreviewUrls((prev) => {
                  const next = [...prev];
                  for (const u of finalRun.preview_urls!) if (!next.includes(u)) next.push(u);
                  return next;
                });
              }
              if (finalRun.output) {
                setOutput((prev) => (finalRun.output!.length > prev.length ? finalRun.output! : prev));
              }
              onFinishedRef.current?.(finalRun);
            })
            .catch(() => {
              onFinishedRef.current?.({ ...initialRun, state: nextState });
            });
        }
      },
    }).catch(() => {
      // stream closed or aborted
    });

    return () => ac.abort();
  }, [initialRun.id, initialRun.state]);

  const terminal = isTerminalRunState(runState);

  const handleCancel = async () => {
    setCancelling(true);
    try {
      await api("POST", `agent-runs/${encodeURIComponent(initialRun.id)}:cancel`, {});
    } catch (e: any) {
      toast.error(e?.message || "Could not cancel run");
    } finally {
      setCancelling(false);
    }
  };

  return (
    <div className="space-y-2.5 rounded-lg border border-border bg-card p-3.5 text-sm">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-medium text-foreground">{harnessDisplayName(initialRun.harness)}</span>
          <Badge variant={runStateBadgeVariant(runState)}>{runStateLabel(runState)}</Badge>
          {initialRun.task_id && (
            <span className="text-xs text-muted-foreground">task {initialRun.task_id}</span>
          )}
        </div>
        {!terminal && (
          <Button
            type="button"
            size="sm"
            variant="destructive"
            disabled={cancelling}
            onClick={handleCancel}
          >
            {cancelling ? "Cancelling…" : "Cancel"}
          </Button>
        )}
      </div>

      {toolChips.length > 0 && (
        <div className="flex flex-wrap gap-1.5">
          {toolChips.map((chip, idx) => (
            <Badge key={`${chip}-${idx}`} variant="outline" className="font-normal">
              {chip}
            </Badge>
          ))}
        </div>
      )}

      {output && (
        <pre
          ref={outputRef}
          className="max-h-56 overflow-auto whitespace-pre-wrap rounded-md border border-border bg-muted/50 p-2.5 font-mono text-xs text-foreground"
        >
          {output}
        </pre>
      )}

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {(initialRun.interactive || proposals.length > 0 || previewUrls.length > 0) && (
        <div className="flex flex-wrap gap-2">
          {initialRun.interactive && (
            <Button size="sm" asChild>
              <a href={`#/studio/${encodeURIComponent(initialRun.id)}`}>Open in Studio</a>
            </Button>
          )}
          {proposals.map((p) => (
            <Button key={p} size="sm" asChild>
              <a href={`#/${p}`}>Review {p.replace("proposals/", "proposal ")}</a>
            </Button>
          ))}
          {previewUrls.map((u) => (
            <Button key={u} size="sm" variant="outline" asChild>
              <a href={u} target="_blank" rel="noopener noreferrer">
                Open sandbox preview
                <ExternalLink className="ml-1.5 size-3.5" />
              </a>
            </Button>
          ))}
        </div>
      )}
    </div>
  );
}

const STUDIO_ROLES = [
  { id: "people/sandbox-admin", label: "Admin" },
  { id: "people/sam", label: "Member" },
  { id: "people/june", label: "Guest" },
] as const;

const STUDIO_IDEAS = [
  "Illustrated family recipe book with cozy meal cards and kitchen icons",
  "Kids' chore chart with cheerful custom star illustrations and weekly rewards",
  "Home garden planner with a visual bed map and seasonal botanical icons",
];

const CHANGE_IDEAS = [
  "Add warm custom SVG illustrations and a friendlier empty state",
  "Make the layout cleaner on mobile phones",
  "Add search, category filters, and a print-friendly view",
];

const ARTWORK_NUDGE =
  "\n\nVisual craft: Include cohesive custom inline SVG artwork, warm illustrated empty states, and clean editorial typography that fits Homestead's warm sage-neutral palette.";

function ActiveStudioSession({ initialRun }: { initialRun: AgentRun }) {
  const { refreshBadges } = useHomestead();
  const [runState, setRunState] = useState(initialRun.state);
  const [messages, setMessages] = useState<AgentRunMessage[]>(
    Array.isArray(initialRun.messages) ? [...initialRun.messages] : [],
  );
  const [liveAssistantText, setLiveAssistantText] = useState("");
  const [milestones, setMilestones] = useState<Map<string, { label: string; done: boolean }>>(() => {
    const map = new Map<string, { label: string; done: boolean }>();
    for (const ev of initialRun.events || []) {
      if (ev.kind === "tool" && ev.tool) {
        const m = studioMilestoneForTool(ev.tool);
        if (!m) continue;
        const done = ev.status === "completed" || ev.status === "allowed";
        const prev = map.get(m.key);
        map.set(m.key, { label: m.label, done: done || Boolean(prev?.done) });
      }
    }
    return map;
  });
  const [error, setError] = useState(initialRun.error || "");
  const [activeTool, setActiveTool] = useState<string | null>(null);
  const [toolErrors, setToolErrors] = useState<string[]>(() => {
    const errs: string[] = [];
    for (const ev of initialRun.events || []) {
      if (ev.kind === "tool" && ev.status === "error" && ev.text) {
        errs.push(ev.tool ? `${ev.tool}: ${ev.text}` : ev.text);
      } else if (ev.kind === "permission" && ev.status === "rejected" && ev.text) {
        errs.push(ev.text);
      }
    }
    return errs.slice(-5);
  });
  const [proposals, setProposals] = useState<string[]>(
    Array.isArray(initialRun.proposals) ? [...initialRun.proposals] : [],
  );
  const [sandboxId, setSandboxId] = useState(initialRun.sandbox_id || "");
  const [previewAppId, setPreviewAppId] = useState(initialRun.preview_app_id || "");
  const [currentPreviewUrl, setCurrentPreviewUrl] = useState(
    () => (initialRun.preview_urls && initialRun.preview_urls[initialRun.preview_urls.length - 1]) || "",
  );
  const [iframeKey, setIframeKey] = useState(0);
  const [currentRole, setCurrentRole] = useState<string>("people/sandbox-admin");
  const [previewStatus, setPreviewStatus] = useState("");
  const [replyText, setReplyText] = useState("");
  const [busyAction, setBusyAction] = useState<string | null>(null);

  const threadRef = useRef<HTMLDivElement>(null);
  const liveTextRef = useRef("");
  const sandboxRef = useRef({ sandboxId, previewAppId, currentRole, currentPreviewUrl });
  sandboxRef.current = { sandboxId, previewAppId, currentRole, currentPreviewUrl };

  useEffect(() => {
    if (threadRef.current) {
      threadRef.current.scrollTop = threadRef.current.scrollHeight;
    }
  }, [messages, liveAssistantText]);

  const setPreviewUrl = useCallback((url: string, forceReload = false) => {
    if (!url) return;
    setCurrentPreviewUrl((prev) => {
      if (prev !== url || forceReload) {
        setIframeKey((k) => k + 1);
      }
      return url;
    });
  }, []);

  const refreshPreview = useCallback(async () => {
    const { sandboxId: sid, previewAppId: aid, currentRole: role, currentPreviewUrl: curUrl } = sandboxRef.current;
    if (sid && aid) {
      try {
        const res = await api<{ url?: string }>("POST", `sandboxes/${encodeURIComponent(sid)}:previewUrl`, {
          app: aid,
          as: role,
        });
        if (res?.url) {
          setPreviewUrl(res.url, true);
          return;
        }
      } catch {
        // fallback to reloading current URL
      }
    }
    if (curUrl) setPreviewUrl(curUrl, true);
  }, [setPreviewUrl]);

  const handleRoleSwitch = async (roleId: string, label: string) => {
    if (!sandboxId || !previewAppId) return;
    setCurrentRole(roleId);
    setPreviewStatus(`Switching to ${label}…`);
    try {
      const res = await api<{ url?: string }>("POST", `sandboxes/${encodeURIComponent(sandboxId)}:previewUrl`, {
        app: previewAppId,
        as: roleId,
      });
      setPreviewStatus(`Viewing as ${label}`);
      if (res?.url) setPreviewUrl(res.url, true);
    } catch (e: any) {
      setPreviewStatus("");
      toast.error(e?.message || "Could not switch role");
    }
  };

  useEffect(() => {
    if (isTerminalRunState(initialRun.state)) return;
    const ac = new AbortController();
    let seenSeq = (initialRun.events || []).reduce((m, e) => Math.max(m, e.seq || 0), 0);

    streamAgentRun(initialRun.id, {
      signal: ac.signal,
      onEvent: (evKind, data) => {
        if (data && typeof data === "object" && typeof data.seq === "number") {
          if (data.seq <= seenSeq) return;
          seenSeq = data.seq;
        }
        if (evKind === "user_message" && data?.text) {
          liveTextRef.current = "";
          setLiveAssistantText("");
          setToolErrors([]);
          setMessages((prev) => [...prev, { role: "user", text: data.text }]);
        } else if (evKind === "delta" && data?.text) {
          liveTextRef.current += data.text;
          setLiveAssistantText(liveTextRef.current);
        } else if (evKind === "tool" && data?.tool) {
          if (data.status === "in_progress" || data.status === "started") {
            setActiveTool(liveToolActivityLabel(data.tool));
          } else {
            setActiveTool(null);
          }
          if (data.status === "error" || data.status === "failed") {
            const msg = data.text ? `${data.tool}: ${data.text}` : `${data.tool} failed`;
            setToolErrors((prev) => (prev.includes(msg) ? prev : [...prev, msg].slice(-5)));
          }
          const m = studioMilestoneForTool(data.tool);
          if (m && data.status !== "error" && data.status !== "failed") {
            const done = data.status === "completed" || data.status === "allowed";
            setMilestones((prev) => {
              const next = new Map(prev);
              const existing = next.get(m.key);
              next.set(m.key, { label: m.label, done: done || Boolean(existing?.done) });
              return next;
            });
          }
          const detail = data?.detail && typeof data.detail === "object" ? data.detail : null;
          if (detail) {
            if (detail.sandbox_id) setSandboxId(detail.sandbox_id);
            if (detail.preview_app_id) setPreviewAppId(detail.preview_app_id);
            if (detail.preview_url) setPreviewUrl(detail.preview_url, true);
            if (detail.proposal) {
              setProposals((prev) => (prev.includes(detail.proposal) ? prev : [...prev, detail.proposal]));
            }
          }
          const t = String(data.tool).toLowerCase();
          if (
            data.status === "completed" &&
            !detail?.preview_url &&
            (t.includes("sandbox_install") || t.includes("sandbox_patch_files"))
          ) {
            api<AgentRun>("GET", `agent-runs/${encodeURIComponent(initialRun.id)}`)
              .then((snap) => {
                if (!snap) return;
                if (snap.sandbox_id) setSandboxId(snap.sandbox_id);
                if (snap.preview_app_id) setPreviewAppId(snap.preview_app_id);
                const latest = (snap.preview_urls || []).slice(-1)[0];
                if (latest) {
                  setPreviewUrl(latest, true);
                } else {
                  refreshPreview();
                }
              })
              .catch(() => {});
          }
        } else if (evKind === "permission" && data?.status === "rejected" && data?.text) {
          setToolErrors((prev) => (prev.includes(data.text) ? prev : [...prev, data.text].slice(-5)));
        } else if (evKind === "status" && data?.status) {
          setRunState(data.status);
        } else if (evKind === "turn_done" || evKind === "done" || evKind === "error" || evKind === "snapshot") {
          setActiveTool(null);
          if (liveTextRef.current) {
            const committed = liveTextRef.current;
            liveTextRef.current = "";
            setLiveAssistantText("");
            setMessages((prev) => [...prev, { role: "assistant", text: committed }]);
          }
          const nextState =
            data?.detail?.state ||
            data?.state ||
            data?.status ||
            (evKind === "error" ? "failed" : evKind === "turn_done" ? "waiting" : "succeeded");
          setRunState(nextState);
          const errText = data?.detail?.error || data?.error || (evKind === "error" ? data?.text : null);
          if (errText) setError(errText);
          const detail = data?.detail || data || {};
          if (detail.sandbox_id) setSandboxId(detail.sandbox_id);
          if (detail.preview_app_id) setPreviewAppId(detail.preview_app_id);
          if (Array.isArray(detail.proposals) && detail.proposals.length) {
            setProposals((prev) => {
              const next = [...prev];
              for (const p of detail.proposals) if (!next.includes(p)) next.push(p);
              return next;
            });
          }
          if (Array.isArray(detail.preview_urls) && detail.preview_urls.length) {
            setPreviewUrl(detail.preview_urls[detail.preview_urls.length - 1], evKind === "turn_done");
          }
          if (evKind !== "turn_done") {
            refreshBadges();
          }
        }
      },
    }).catch(() => {});

    return () => ac.abort();
  }, [initialRun.id, initialRun.state, refreshBadges, refreshPreview, setPreviewUrl]);

  const sendReply = async (text: string, actionName: string) => {
    const prompt = text.trim();
    if (!prompt) return;
    setBusyAction(actionName);
    try {
      if (actionName === "reply") setReplyText("");
      await api("POST", `agent-runs/${encodeURIComponent(initialRun.id)}:reply`, { prompt });
    } catch (e: any) {
      toast.error(e?.message || "Could not send message");
    } finally {
      setBusyAction(null);
    }
  };

  const handleClose = async () => {
    setBusyAction("close");
    try {
      await api("POST", `agent-runs/${encodeURIComponent(initialRun.id)}:close`, {});
    } catch (e: any) {
      toast.error(e?.message || "Could not finish session");
    } finally {
      setBusyAction(null);
    }
  };

  const handleCancel = async () => {
    setBusyAction("cancel");
    try {
      await api("POST", `agent-runs/${encodeURIComponent(initialRun.id)}:cancel`, {});
    } catch (e: any) {
      toast.error(e?.message || "Could not cancel session");
    } finally {
      setBusyAction(null);
    }
  };

  const terminal = isTerminalRunState(runState);
  const milestoneList = Array.from(milestones.entries());

  return (
    <div className="space-y-4">
      <PageHeader
        backHref="#/studio"
        backLabel="New Studio session"
        title={
          <span className="inline-flex flex-wrap items-center gap-2">
            <span>
              App Studio{initialRun.app_id ? ` · ${initialRun.app_id}` : ""}
            </span>
            <Badge variant={runStateBadgeVariant(runState)}>{runStateLabel(runState)}</Badge>
          </span>
        }
        actions={
          <span className="text-sm text-muted-foreground">{harnessDisplayName(initialRun.harness)}</span>
        }
      />

      <div className="grid gap-4 lg:grid-cols-2">
        {/* Left pane: Milestones, thread, proposals, composer */}
        <Card className="flex flex-col">
          <CardContent className="flex flex-1 flex-col gap-3 pt-4">
            {milestoneList.length > 0 && (
              <div className="flex flex-wrap gap-1.5">
                {milestoneList.map(([key, m]) => (
                  <Badge
                    key={key}
                    variant={m.done ? "default" : "secondary"}
                    className="gap-1 font-normal"
                  >
                    {m.done ? <Check className="size-3" /> : <Loader2 className="size-3 animate-spin" />}
                    {m.done ? m.label : `${m.label}…`}
                  </Badge>
                ))}
              </div>
            )}

            <div
              ref={threadRef}
              className="flex max-h-[460px] min-h-[260px] flex-1 flex-col gap-2.5 overflow-y-auto rounded-lg border border-border bg-muted/30 p-3"
            >
              {messages.map((m, idx) => (
                <div
                  key={idx}
                  className={cn(
                    "max-w-[92%] whitespace-pre-wrap rounded-lg px-3 py-2 text-sm",
                    m.role === "user"
                      ? "self-end bg-primary text-primary-foreground"
                      : "self-start border border-border bg-card text-card-foreground",
                  )}
                >
                  {m.text}
                </div>
              ))}
              {liveAssistantText && (
                <div className="max-w-[92%] self-start whitespace-pre-wrap rounded-lg border border-border bg-card px-3 py-2 text-sm text-card-foreground">
                  {liveAssistantText}
                </div>
              )}
              {(runState === "starting" || runState === "running") && (
                <div className="inline-flex items-center gap-2 self-start rounded-md px-1 py-1 text-xs text-muted-foreground">
                  <Loader2 className="size-3.5 animate-spin" />
                  <span>{activeTool || "Working in Homestead…"}</span>
                </div>
              )}
              {messages.length === 0 && !liveAssistantText && runState !== "starting" && runState !== "running" && (
                <p className="py-8 text-center text-sm text-muted-foreground">
                  Waiting for the assistant to start…
                </p>
              )}
            </div>

            {toolErrors.length > 0 && (
              <Alert variant="destructive">
                <AlertDescription className="space-y-1 text-xs">
                  {toolErrors.map((msg, idx) => (
                    <div key={`${msg}-${idx}`}>{msg}</div>
                  ))}
                </AlertDescription>
              </Alert>
            )}

            {error && (
              <Alert variant="destructive">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}

            {proposals.length > 0 && (
              <div className="flex flex-wrap gap-2">
                {proposals.map((p) => (
                  <Button key={p} asChild>
                    <a href={`#/${p}`}>Review &amp; Approve ({p.replace("proposals/", "")})</a>
                  </Button>
                ))}
              </div>
            )}

            {initialRun.interactive && !terminal && (
              <div className="space-y-2 border-t border-border pt-3">
                <Textarea
                  value={replyText}
                  onChange={(e) => setReplyText(e.target.value)}
                  disabled={runState !== "waiting" || busyAction !== null}
                  placeholder='Ask for a tweak, e.g. "Make overdue items red" or "Add a filter by person"…'
                  className="min-h-[68px]"
                />
                <div className="flex flex-wrap gap-2">
                  <Button
                    type="button"
                    disabled={runState !== "waiting" || busyAction !== null || !replyText.trim()}
                    onClick={() => sendReply(replyText, "reply")}
                  >
                    <Send className="mr-1.5 size-3.5" />
                    Send follow-up
                  </Button>
                  <Button
                    type="button"
                    variant="secondary"
                    disabled={runState !== "waiting" || busyAction !== null}
                    onClick={() =>
                      sendReply(
                        "Looks great! Please run validate_app, fix any steward warnings, and submit the final proposal with propose_app (passing sandbox_preview_url).",
                        "ship",
                      )
                    }
                  >
                    <Sparkles className="mr-1.5 size-3.5" />
                    Ship it (Propose)
                  </Button>
                  <Button
                    type="button"
                    variant="outline"
                    disabled={busyAction !== null}
                    onClick={handleClose}
                  >
                    <Square className="mr-1.5 size-3.5" />
                    Finish session
                  </Button>
                  <Button
                    type="button"
                    variant="destructive"
                    disabled={busyAction !== null}
                    onClick={handleCancel}
                  >
                    <XCircle className="mr-1.5 size-3.5" />
                    Cancel
                  </Button>
                </div>
              </div>
            )}
          </CardContent>
        </Card>

        {/* Right pane: Live Sandbox Preview + Role Switcher */}
        <Card className="flex flex-col">
          <CardHeader className="pb-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <CardTitle className="text-base">Live sandbox preview</CardTitle>
              <div className="flex flex-wrap items-center gap-1.5">
                {sandboxId && previewAppId && (
                  <div className="inline-flex rounded-md border border-border bg-muted/50 p-0.5">
                    {STUDIO_ROLES.map((r) => (
                      <Button
                        key={r.id}
                        type="button"
                        size="sm"
                        variant={currentRole === r.id ? "secondary" : "ghost"}
                        className={cn("h-7 px-2 text-xs", currentRole === r.id && "bg-card shadow-xs")}
                        onClick={() => handleRoleSwitch(r.id, r.label)}
                      >
                        {r.label}
                      </Button>
                    ))}
                  </div>
                )}
                <Button type="button" size="sm" variant="outline" onClick={refreshPreview}>
                  <RefreshCw className="mr-1.5 size-3.5" />
                  Reload
                </Button>
                {currentPreviewUrl && (
                  <Button size="sm" variant="outline" asChild>
                    <a href={currentPreviewUrl} target="_blank" rel="noopener noreferrer">
                      Open tab
                      <ExternalLink className="ml-1.5 size-3.5" />
                    </a>
                  </Button>
                )}
              </div>
            </div>
            {previewStatus && <CardDescription>{previewStatus}</CardDescription>}
          </CardHeader>
          <CardContent className="flex flex-1 flex-col">
            {currentPreviewUrl ? (
              <iframe
                key={`${currentPreviewUrl}-${iframeKey}`}
                src={currentPreviewUrl}
                title="Live sandbox preview"
                className="min-h-[520px] w-full flex-1 rounded-lg border border-border bg-background"
              />
            ) : (
              <div className="flex min-h-[360px] flex-1 items-center justify-center rounded-lg border border-dashed border-border p-8 text-center text-sm text-muted-foreground">
                Your live sandbox preview will appear here as soon as the assistant installs the first draft.
              </div>
            )}
          </CardContent>
        </Card>
      </div>
    </div>
  );
}

export function StudioView({ runId, query }: { runId?: string | null; query?: string }) {
  const { me, navigate } = useHomestead();
  const isAdmin = me?.role === "admin";

  const params = useMemo(() => new URLSearchParams(query || ""), [query]);
  const initialModeParam = params.get("mode") || "build";
  const preApp = params.get("app") || "";
  const preSourceParam = params.get("source") || "";
  const prePath = params.get("path") || "";
  const prePrompt = params.get("prompt") || "";
  const preFromCollection = params.get("from_collection") || "";
  const preFilter = params.get("filter") || "";
  const preLabel = params.get("label") || "";
  const preCount = params.get("count") || "";

  const derivedFromCollectionPrompt = useMemo(() => {
    if (!preFromCollection) return "";
    const subject = preLabel ? `${preLabel} documents` : `records in "${preFromCollection}"`;
    const countNote = preCount ? ` (currently ${preCount} matching)` : "";
    const filterNote = preFilter ? ` matching filter \`${preFilter}\`` : "";
    return `Build a specialized Homestead app on top of the existing "${preFromCollection}" collection for ${subject}${filterNote}${countNote}. Use a collection trigger on "${preFromCollection}" (on create/update), request "${preFromCollection}:extend" to record back-links under ext.<app_id>, and include a manual backfill handler so existing matching documents can be synced retroactively.`;
  }, [preFromCollection, preFilter, preLabel, preCount]);

  const [loading, setLoading] = useState(true);
  const [installedApps, setInstalledApps] = useState<any[]>([]);
  const [harnessInfo, setHarnessInfo] = useState<AgentHarnessesResponse>({
    via_front_door: false,
    default_agent: null,
    connected_mcp_count: 0,
    harnesses: [],
  });
  const [recentRuns, setRecentRuns] = useState<AgentRun[]>([]);
  const [activeRun, setActiveRun] = useState<AgentRun | null>(null);

  // Minimal composer state
  const [targetApp, setTargetApp] = useState<{
    id: string;
    mode: "change" | "remix";
    source: string;
  } | null>(() =>
    preApp
      ? {
          id: preApp,
          mode: initialModeParam === "remix" ? "remix" : "change",
          source: preSourceParam || "installed",
        }
      : null,
  );
  const [prompt, setPrompt] = useState(
    () =>
      prePrompt ||
      derivedFromCollectionPrompt ||
      (prePath ? `On page ${prePath}: ` : ""),
  );
  const [includeArtwork, setIncludeArtwork] = useState(true);
  const [submitting, setSubmitting] = useState(false);
  const [formError, setFormError] = useState("");
  const [queuedTask, setQueuedTask] = useState<any>(null);

  useEffect(() => {
    if (preApp) {
      setTargetApp({
        id: preApp,
        mode: initialModeParam === "remix" ? "remix" : "change",
        source: preSourceParam || "installed",
      });
    } else {
      setTargetApp(null);
    }
  }, [preApp, initialModeParam, preSourceParam]);

  useEffect(() => {
    if (prePrompt) setPrompt(prePrompt);
    else if (derivedFromCollectionPrompt) setPrompt(derivedFromCollectionPrompt);
    else if (prePath) setPrompt(`On page ${prePath}: `);
  }, [prePrompt, derivedFromCollectionPrompt, prePath]);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setActiveRun(null);

    Promise.all([
      api<{ results?: any[] }>("GET", "apps").catch(() => ({ results: [] })),
      isAdmin
        ? api<AgentHarnessesResponse>("GET", "homestead/agent-harnesses").catch(() => ({
            via_front_door: false,
            default_agent: null,
            connected_mcp_count: 0,
            harnesses: [],
          }))
        : Promise.resolve({
            via_front_door: false,
            default_agent: null,
            connected_mcp_count: 0,
            harnesses: [],
          }),
      isAdmin
        ? api<{ agent_runs?: AgentRun[]; results?: AgentRun[] }>("GET", "agent-runs").catch(() => ({
            agent_runs: [],
          }))
        : Promise.resolve({ agent_runs: [] }),
      runId ? api<AgentRun>("GET", `agent-runs/${encodeURIComponent(runId)}`).catch(() => null) : Promise.resolve(null),
    ]).then(([appsRes, hInfo, runsRes, runRes]) => {
      if (cancelled) return;
      const inst = (appsRes.results || []).filter((a: any) => a.version);
      const runs = Array.isArray((runsRes as any).agent_runs)
        ? (runsRes as any).agent_runs
        : (runsRes as any).results || [];
      setInstalledApps(inst);
      setHarnessInfo(hInfo || { via_front_door: false, default_agent: null, harnesses: [] });
      setRecentRuns(runs);
      setActiveRun(runRes);
      setLoading(false);
    });

    return () => {
      cancelled = true;
    };
  }, [isAdmin, runId]);

  if (loading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-9 w-48" />
        <Skeleton className="h-56 w-full" />
      </div>
    );
  }

  if (activeRun) {
    return <ActiveStudioSession key={activeRun.id} initialRun={activeRun} />;
  }

  const defaultAgent = harnessInfo.default_agent || null;
  const hasMcpAssistant = (harnessInfo.connected_mcp_count || 0) > 0;
  const needsSetup = isAdmin && !defaultAgent && !hasMcpAssistant && !harnessInfo.via_front_door;
  const targetAppDisplay = targetApp
    ? installedApps.find((a) => a.id === targetApp.id)?.display_name || targetApp.id
    : null;

  const composeSpec = () => {
    const idea = prompt.trim();
    if (!idea) throw new Error("Describe what you'd like to build or change first.");
    const artSuffix = includeArtwork ? ARTWORK_NUDGE : "";
    if (targetApp?.mode === "remix") {
      const srcNote =
        targetApp.source === "registry"
          ? `Fetch it from the App Registry using get_registry_app_files("${targetApp.id}").`
          : `Read its current files using get_app_files("${targetApp.id}").`;
      return {
        mode: "remix",
        appId: targetApp.id,
        taskKind: "remix_app",
        title: `Remix ${targetApp.id}: ${idea.slice(0, 120)}`,
        context: { source_app: targetApp.id, source: targetApp.source },
        prompt: `Remix the app "${targetApp.id}": ${idea}\n\n${srcNote} Fork this as a new app with a fresh lowercase id and set manifest.remixed_from unless keeping existing data makes more sense.${artSuffix}`,
      };
    }
    if (targetApp) {
      return {
        mode: "change",
        appId: targetApp.id,
        taskKind: "change_app",
        title: `Change ${targetApp.id}: ${idea.slice(0, 120)}`,
        context: { app_id: targetApp.id, ...(prePath ? { path: prePath } : {}) },
        prompt: `Change the installed app "${targetApp.id}": ${idea}${artSuffix}`,
      };
    }
    return {
      mode: "build",
      appId: null,
      taskKind: "build_app",
      title: idea.slice(0, 140),
      context: {},
      prompt: `${idea}${artSuffix}`,
    };
  };

  const handleSubmit = async (e?: FormEvent) => {
    e?.preventDefault();
    setFormError("");
    setQueuedTask(null);
    let spec: ReturnType<typeof composeSpec>;
    try {
      spec = composeSpec();
    } catch (err: any) {
      setFormError(err?.message || String(err));
      return;
    }

    setSubmitting(true);
    try {
      if (defaultAgent) {
        const started = await api<AgentRun>("POST", "agent-runs", {
          prompt: spec.prompt,
          interactive: true,
          mode: spec.mode,
          app_id: spec.appId || undefined,
        });
        navigate(`/studio/${encodeURIComponent(started.id)}`);
      } else {
        const created = await api("POST", "agent-tasks", {
          kind: spec.taskKind,
          title: spec.title,
          detail: spec.prompt,
          context: spec.context,
        });
        setQueuedTask(created);
        setPrompt("");
        toast.success(`Sent "${created.title}" to your assistant`);
      }
    } catch (err: any) {
      setFormError(err?.message || String(err));
    } finally {
      setSubmitting(false);
    }
  };

  const chips = targetApp ? CHANGE_IDEAS : STUDIO_IDEAS;

  return (
    <div className="space-y-6">
      {/* Art-directed App Studio atelier banner */}
      <section className="relative overflow-hidden rounded-3xl border border-border/80 bg-[#f3f6f1] shadow-[0_1px_2px_rgba(16,24,20,0.04),0_12px_32px_-16px_rgba(16,24,20,0.08)] dark:bg-[#1a221d]">
        <img
          src="/console/art/studio-atelier.jpg"
          alt=""
          className="pointer-events-none absolute inset-0 size-full object-cover object-right opacity-95 dark:opacity-50"
        />
        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-0 bg-gradient-to-r from-[#f3f6f1] via-[#f3f6f1]/90 to-transparent sm:via-[#f3f6f1]/68 dark:from-[#18201b] dark:via-[#18201b]/90 dark:to-[#18201b]/20"
        />
        <div className="relative flex min-h-[152px] flex-col justify-end p-6 sm:min-h-[172px] sm:p-8">
          <div className="max-w-lg space-y-1.5">
            <h1 className="text-[1.75rem] leading-[1.15] font-semibold tracking-[-0.025em] text-foreground sm:text-[2.1rem]">
              App Studio
            </h1>
            <p className="text-[15px] leading-[1.5] text-muted-foreground">
              Describe what you want to build or redesign. Your assistant drafts it in a private
              sandbox before you approve.
            </p>
          </div>
        </div>
      </section>

      {needsSetup ? (
        <Card>
          <CardHeader className="pb-3">
            <CardTitle className="text-lg">Connect your AI assistant</CardTitle>
            <CardDescription>
              Connect once with one click and App Studio will be ready every time you open it.
            </CardDescription>
          </CardHeader>
          <CardContent>
            <AgentConnectPanel
              harnessInfo={harnessInfo}
              onChange={(updated) => setHarnessInfo(updated)}
              variant="inline"
            />
          </CardContent>
        </Card>
      ) : (
        <Card>
          <CardContent className="pt-6">
            <form onSubmit={handleSubmit} className="space-y-4">
              {targetApp && (
                <div className="flex items-center gap-2">
                  <span className="inline-flex items-center gap-2 rounded-lg bg-accent px-3 py-1.5 text-[13px] text-accent-foreground">
                    <span>
                      {targetApp.mode === "remix" ? "Remixing" : "Changing"}{" "}
                      <strong>{targetAppDisplay}</strong>
                    </span>
                    <button
                      type="button"
                      aria-label={`Clear ${targetAppDisplay}`}
                      onClick={() => setTargetApp(null)}
                      className="rounded-full p-0.5 hover:bg-background/50"
                    >
                      <X className="size-3.5" />
                    </button>
                  </span>
                </div>
              )}

              <div className="space-y-2">
                <Label htmlFor="studio-prompt" className="text-sm font-medium">
                  {targetApp
                    ? `What would you like to change in ${targetAppDisplay}?`
                    : "What would you like to craft?"}
                </Label>
                <Textarea
                  id="studio-prompt"
                  name="prompt"
                  value={prompt}
                  onChange={(e) => {
                    setPrompt(e.target.value);
                    if (formError) setFormError("");
                  }}
                  onKeyDown={(e) => {
                    if (e.nativeEvent.isComposing) return;
                    if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && !submitting) {
                      e.preventDefault();
                      handleSubmit();
                    }
                  }}
                  placeholder={
                    targetApp
                      ? 'e.g. "Add warm custom icons and a cleaner mobile layout"'
                      : 'e.g. "An illustrated family recipe book with cozy meal cards and a weekly plan"'
                  }
                  className="min-h-[116px] text-[15px]"
                  autoFocus
                />
              </div>

              <div className="flex flex-wrap gap-2">
                {chips.map((text) => (
                  <button
                    key={text}
                    type="button"
                    onClick={() => setPrompt(text)}
                    className="rounded-full border border-border bg-muted/45 px-3 py-1 text-[13px] text-muted-foreground transition-[background-color,color,border-color] duration-150 hover:border-primary/35 hover:bg-accent hover:text-accent-foreground"
                  >
                    {text}
                  </button>
                ))}
              </div>

              <div className="flex items-center justify-between gap-3 rounded-xl border border-border/70 bg-muted/25 px-3.5 py-2.5">
                <div className="min-w-0">
                  <Label htmlFor="studio-include-art" className="text-sm font-medium">
                    Include custom artwork and icons
                  </Label>
                  <p className="text-[13px] text-muted-foreground">
                    Encourages warm inline SVG illustrations and crafted empty states.
                  </p>
                </div>
                <Switch
                  id="studio-include-art"
                  checked={includeArtwork}
                  onCheckedChange={setIncludeArtwork}
                />
              </div>

              {formError && (
                <Alert variant="destructive" role="alert">
                  <AlertDescription>{formError}</AlertDescription>
                </Alert>
              )}

              <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
                <Button type="submit" className="h-10 px-5" disabled={submitting}>
                  {submitting ? (
                    <Loader2 className="mr-1.5 size-4 animate-spin" />
                  ) : (
                    <Sparkles className="mr-1.5 size-4" />
                  )}
                  {targetApp ? "Apply changes" : "Build"}
                </Button>

                {isAdmin && (
                  <p className="text-[13px] text-muted-foreground">
                    {defaultAgent ? (
                      <>
                        Using <strong className="font-medium text-foreground">{harnessDisplayName(defaultAgent)}</strong>
                        {defaultAgent === "codex" || defaultAgent === "gemini"
                          ? " (local CLI)"
                          : ""}{" "}
                        ·{" "}
                        <a
                          href="#/settings?tab=ai"
                          className="underline underline-offset-4 hover:text-foreground"
                        >
                          Change
                        </a>
                      </>
                    ) : harnessInfo.via_front_door ? (
                      "Sending to your connected MCP assistant (live sessions run at home)."
                    ) : (
                      <>
                        Sending to your connected MCP assistant ·{" "}
                        <a
                          href="#/settings?tab=ai"
                          className="underline underline-offset-4 hover:text-foreground"
                        >
                          Settings
                        </a>
                      </>
                    )}
                  </p>
                )}
              </div>

              {queuedTask && (
                <div
                  role="status"
                  aria-live="polite"
                  className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-primary/25 bg-accent/50 px-3.5 py-2.5 text-sm"
                >
                  <span>Queued &ldquo;{queuedTask.title}&rdquo; for your assistant.</span>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={() =>
                      copyToClipboard(promptForAgentTask(queuedTask), "Prompt copied to clipboard")
                    }
                  >
                    <Copy className="mr-1.5 size-3.5" />
                    Copy prompt
                  </Button>
                </div>
              )}
            </form>
          </CardContent>
        </Card>
      )}

      {recentRuns.length > 0 && (
        <div className="space-y-3">
          <h2 className="text-lg font-semibold tracking-tight">Recent sessions</h2>
          <Card>
            <CardContent className="p-0">
              <Table>
                <TableBody>
                  {recentRuns.slice(0, 8).map((r) => (
                    <TableRow key={r.id}>
                      <TableCell>
                        <a
                          href={`#/studio/${encodeURIComponent(r.id)}`}
                          className="font-medium text-primary hover:underline"
                        >
                          {r.messages?.[0]?.text?.slice(0, 80) || r.id}
                        </a>
                      </TableCell>
                      <TableCell>
                        <Badge variant={runStateBadgeVariant(r.state)}>{runStateLabel(r.state)}</Badge>
                      </TableCell>
                      <TableCell className="text-right text-muted-foreground">
                        {harnessDisplayName(r.harness)} · {when(r.create_time)}
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </CardContent>
          </Card>
        </div>
      )}
    </div>
  );
}

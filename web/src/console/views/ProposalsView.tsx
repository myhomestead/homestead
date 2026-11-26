import { useCallback, useEffect, useMemo, useState } from "react";
import { Copy, Play, Plus } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when, words } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { promptForAgentTask } from "../components/WishForAppCard";
import { EmptyState } from "@/components/shared/empty-state";
import { PageHeader } from "@/components/shared/page-header";
import { Card, CardContent } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Table, TableBody, TableCell, TableRow } from "@/components/ui/table";

function proposalBadgeVariant(state?: string): "default" | "secondary" | "destructive" | "outline" {
  if (state === "open") return "default";
  if (state === "rejected" || state === "failed") return "destructive";
  return "secondary";
}

function taskKindLabel(kind?: string): string {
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

async function copyPrompt(text: string) {
  try {
    await navigator.clipboard.writeText(text);
    toast.success("Prompt copied to clipboard");
  } catch {
    window.prompt("Copy this:", text);
  }
}

function ProposalsTable({ items }: { items: any[] }) {
  return (
    <Card>
      <Table>
        <TableBody>
          {items.map((p) => (
            <TableRow key={p.id}>
              <TableCell className="font-medium">
                <a
                  href={`#/proposals/${encodeURIComponent(p.id)}`}
                  className="text-primary underline-offset-4 hover:underline"
                >
                  {p.title}
                </a>
              </TableCell>
              <TableCell>
                <Badge variant={proposalBadgeVariant(p.state)}>{p.state}</Badge>
              </TableCell>
              <TableCell className="text-right text-xs text-muted-foreground">
                {p.proposer} · {when(p.create_time)}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </Card>
  );
}

function ProposalsAgentTasks() {
  const { me, navigate } = useHomestead();
  const isAdmin = me?.role === "admin";
  const [kind, setKind] = useState("build_app");
  const [taskTitle, setTaskTitle] = useState("");
  const [detail, setDetail] = useState("");
  const [saving, setSaving] = useState(false);
  const [composerOpen, setComposerOpen] = useState(false);
  const [created, setCreated] = useState<any>(null);
  const [tasks, setTasks] = useState<any[]>([]);
  const [harnessInfo, setHarnessInfo] = useState<{
    via_front_door?: boolean;
    default_agent?: string | null;
  }>({
    via_front_door: false,
    default_agent: null,
  });

  const loadTasks = useCallback(async () => {
    const res = await api("GET", "agent-tasks").catch(() => ({ agent_tasks: [] }));
    const all = Array.isArray(res.agent_tasks) ? res.agent_tasks : res.results || [];
    setTasks(all.filter((t: any) => t.state === "open" || t.state === "claimed"));
  }, []);

  useEffect(() => {
    loadTasks();
    if (isAdmin) {
      api("GET", "homestead/agent-harnesses")
        .then((res) => setHarnessInfo(res || { via_front_door: false, default_agent: null }))
        .catch(() => {});
    }
  }, [isAdmin, loadTasks]);

  const hasDefaultAgent = Boolean(harnessInfo.default_agent);

  const handleAddTask = async () => {
    const trimmed = taskTitle.trim();
    if (!trimmed) {
      toast.error("Type a short request first.");
      return;
    }
    setSaving(true);
    try {
      const res = await api("POST", "agent-tasks", {
        kind,
        title: trimmed,
        detail: detail.trim(),
        context: {},
      });
      setTaskTitle("");
      setDetail("");
      setCreated(res);
      toast.success(`Added "${res.title}" to your assistant's task queue.`);
      await loadTasks();
    } catch (err: any) {
      toast.error(err?.message || "Could not add task");
    } finally {
      setSaving(false);
    }
  };

  const handleRunTask = async (task: any) => {
    try {
      const started = await api<{ id?: string }>(
        "POST",
        `agent-tasks/${encodeURIComponent(task.id)}:run`,
        { interactive: true },
      );
      if (started?.id) {
        navigate(`/studio/${encodeURIComponent(started.id)}`);
        return;
      }
      toast.success("Started in App Studio");
      await loadTasks();
    } catch (err: any) {
      toast.error(err?.message || "Could not start assistant run");
    }
  };

  const handleDismiss = async (task: any) => {
    try {
      await api("POST", `agent-tasks/${encodeURIComponent(task.id)}:dismiss`, {});
      toast.success("Task dismissed");
      await loadTasks();
    } catch (err: any) {
      toast.error(err?.message || "Could not dismiss task");
    }
  };

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 className="text-lg font-semibold tracking-tight text-foreground">Assistant tasks</h2>
          <p className="text-sm text-muted-foreground">
            Queue a request here, or open{" "}
            <a href="#/studio" className="font-medium text-primary underline underline-offset-4">
              App Studio
            </a>{" "}
            to build interactively.
          </p>
        </div>
        <Button
          type="button"
          size="sm"
          variant={composerOpen ? "ghost" : "outline"}
          onClick={() => setComposerOpen((v) => !v)}
        >
          {composerOpen ? (
            "Hide form"
          ) : (
            <>
              <Plus className="mr-1.5 size-3.5" />
              Queue a task
            </>
          )}
        </Button>
      </div>

      {composerOpen && (
        <Card className="hs-panel-enter">
          <CardContent className="space-y-4 pt-6">
            <div className="grid gap-3 sm:grid-cols-2">
              <div className="space-y-1.5">
                <Label htmlFor="prop-task-kind">What would you like help with?</Label>
                <Select value={kind} onValueChange={setKind}>
                  <SelectTrigger id="prop-task-kind" className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="build_app">Build a new app</SelectItem>
                    <SelectItem value="change_app">Change an existing app</SelectItem>
                    <SelectItem value="remix_app">Remix an app</SelectItem>
                    <SelectItem value="mesh_schemas">Connect two apps together</SelectItem>
                    <SelectItem value="custom">Something else</SelectItem>
                  </SelectContent>
                </Select>
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="prop-task-title">Request</Label>
                <Input
                  id="prop-task-title"
                  value={taskTitle}
                  onChange={(e) => setTaskTitle(e.target.value)}
                  placeholder='e.g. "Build a family recipe book"'
                />
              </div>
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="prop-task-detail">Extra details (optional)</Label>
              <Textarea
                id="prop-task-detail"
                value={detail}
                onChange={(e) => setDetail(e.target.value)}
                placeholder="What pages, visual style, or connections you want…"
                rows={3}
              />
            </div>

            <div>
              <Button type="button" disabled={saving} onClick={handleAddTask}>
                {saving ? "Adding…" : "Add task"}
              </Button>
            </div>
          </CardContent>
        </Card>
      )}

      {created && (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-primary/25 bg-accent/50 px-4 py-3 text-sm">
          <span>Added &ldquo;{created.title}&rdquo; to your assistant&apos;s task queue.</span>
          <div className="flex flex-wrap gap-2">
            {hasDefaultAgent ? (
              <Button type="button" size="sm" onClick={() => handleRunTask(created)}>
                <Play className="mr-1.5 size-3.5" />
                Run now
              </Button>
            ) : (
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => copyPrompt(promptForAgentTask(created))}
              >
                <Copy className="mr-1.5 size-3.5" />
                Copy prompt
              </Button>
            )}
          </div>
        </div>
      )}

      {tasks.length === 0 ? (
        <p className="text-sm text-muted-foreground">No open tasks right now.</p>
      ) : (
        <Card>
          <CardContent className="divide-y divide-border p-0">
            {tasks.map((t) => (
              <div
                key={t.id}
                className="flex flex-col gap-3 px-4 py-3.5 sm:flex-row sm:items-start sm:justify-between"
              >
                <div className="min-w-0 space-y-1">
                  <div className="text-sm font-medium text-foreground">{t.title}</div>
                  {t.detail && (
                    <p className="text-[13px] whitespace-pre-wrap text-muted-foreground">{t.detail}</p>
                  )}
                  <div className="flex flex-wrap items-center gap-2 text-[13px] text-muted-foreground">
                    <span>{taskKindLabel(t.kind)}</span>
                    <span>·</span>
                    <span>
                      {t.state === "claimed"
                        ? `In progress (${t.claimed_by || "assistant"})`
                        : "Waiting"}
                    </span>
                    <span>·</span>
                    <span>Asked by {String(t.created_by || "").replace("people/", "")}</span>
                    {t.create_time && (
                      <>
                        <span>·</span>
                        <span className="tabular-nums">{when(t.create_time)}</span>
                      </>
                    )}
                  </div>
                </div>
                <div className="flex shrink-0 flex-wrap gap-2">
                  {hasDefaultAgent ? (
                    <Button type="button" size="sm" onClick={() => handleRunTask(t)}>
                      <Play className="mr-1.5 size-3.5" />
                      Run
                    </Button>
                  ) : (
                    <Button type="button" size="sm" variant="outline" onClick={() => copyPrompt(promptForAgentTask(t))}>
                      <Copy className="mr-1.5 size-3.5" />
                      Copy prompt
                    </Button>
                  )}
                  {isAdmin && (
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      className="text-muted-foreground hover:text-destructive"
                      onClick={() => handleDismiss(t)}
                    >
                      Dismiss
                    </Button>
                  )}
                </div>
              </div>
            ))}
          </CardContent>
        </Card>
      )}
    </div>
  );
}

export function ProposalsView() {
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [all, setAll] = useState<any[]>([]);

  const loadData = useCallback(async () => {
    setError("");
    try {
      const res = await api("GET", "proposals");
      setAll(res.results || []);
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadData();
  }, [loadData]);

  const open = useMemo(() => all.filter((p) => p.state === "open"), [all]);
  const rest = useMemo(() => all.filter((p) => p.state !== "open"), [all]);

  if (loading) {
    return (
      <div className="space-y-6">
        <PageHeader
          title="Proposals"
          description="AI assistants and family members suggest changes here. Nothing happens until you approve."
        />
        <Skeleton className="h-32 w-full rounded-xl" />
      </div>
    );
  }

  return (
    <div className="space-y-8">
      <PageHeader
        title="Proposals"
        description="AI assistants and family members suggest changes here. Nothing happens until you approve."
      />

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {open.length > 0 ? (
        <ProposalsTable items={open} />
      ) : (
        <EmptyState
          artwork="proposals"
          title="All caught up"
          detail="When an AI assistant or family member proposes a new app or change, you can review and approve it here."
        />
      )}

      <ProposalsAgentTasks />

      {rest.length > 0 && (
        <section className="space-y-3">
          <h2 className="text-lg font-semibold tracking-tight">Earlier</h2>
          <ProposalsTable items={rest} />
        </section>
      )}
    </div>
  );
}

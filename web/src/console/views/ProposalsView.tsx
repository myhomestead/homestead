import { useCallback, useEffect, useMemo, useState } from "react";
import { Copy, Play, Sparkles } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when, words } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { promptForAgentTask } from "../components/WishForAppCard";
import { harnessDisplayName } from "./StudioView";
import { PageHeader } from "@/components/shared/page-header";
import { Card, CardContent, CardDescription, CardHeader } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";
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
    toast.error("Could not copy to clipboard");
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

function QueuedTasksSection() {
  const { me, navigate } = useHomestead();
  const isAdmin = me?.role === "admin";
  const [tasks, setTasks] = useState<any[]>([]);
  const [harnessInfo, setHarnessInfo] = useState<{ harnesses?: any[] }>({ harnesses: [] });

  const loadTasks = useCallback(async () => {
    const res = await api("GET", "agent-tasks").catch(() => ({ agent_tasks: [] }));
    const all = Array.isArray(res.agent_tasks) ? res.agent_tasks : res.results || [];
    setTasks(all.filter((t: any) => t.state === "open" || t.state === "claimed"));
  }, []);

  useEffect(() => {
    loadTasks();
    if (isAdmin) {
      api("GET", "homestead/agent-harnesses")
        .then((res) => setHarnessInfo(res || { harnesses: [] }))
        .catch(() => {});
    }
  }, [isAdmin, loadTasks]);

  const runnableHarnesses = useMemo(
    () =>
      (harnessInfo.harnesses || []).filter(
        (x: any) =>
          x.runnable && (x.id === "homestead_ai" || x.id === "codex" || x.id === "gemini"),
      ),
    [harnessInfo],
  );

  const handleRunTask = async (task: any, harnessId: string) => {
    try {
      const started = await api<any>("POST", `agent-tasks/${encodeURIComponent(task.id)}:run`, {
        harness: harnessId,
        interactive: true,
      });
      toast.success(`Started with ${harnessDisplayName(harnessId)}`);
      if (started?.id) {
        navigate(`#/studio/${encodeURIComponent(started.id)}`);
        return;
      }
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

  if (tasks.length === 0) return null;

  return (
    <section className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-lg font-semibold tracking-tight">Queued AI requests</h2>
        <Button asChild size="sm" variant="outline">
          <a href="#/studio">
            <Sparkles className="mr-1.5 size-3.5" />
            Open App Studio
          </a>
        </Button>
      </div>
      <Card>
        <CardHeader className="pb-3">
          <CardDescription>
            Requests from your family or the Steward waiting for an AI assistant.
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-2.5">
          {tasks.map((t) => (
            <div
              key={t.id}
              className="flex flex-col gap-3 rounded-lg border border-border bg-muted/20 p-3 sm:flex-row sm:items-start sm:justify-between"
            >
              <div className="space-y-1 min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <Badge variant={t.kind === "schema_migration" ? "destructive" : "secondary"}>
                    {taskKindLabel(t.kind)}
                  </Badge>
                  <span className="font-medium text-sm text-foreground">{t.title}</span>
                </div>
                {t.detail && (
                  <p className="text-xs text-muted-foreground whitespace-pre-wrap">{t.detail}</p>
                )}
                <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                  <Badge variant="outline">
                    {t.state === "claimed"
                      ? `In progress (${t.claimed_by || "assistant"})`
                      : "Waiting"}
                  </Badge>
                  <span>Asked by {String(t.created_by || "").replace("people/", "")}</span>
                  {t.create_time && <span>{when(t.create_time)}</span>}
                </div>
              </div>
              <div className="flex flex-wrap gap-2 shrink-0">
                {runnableHarnesses.slice(0, 2).map((hr: any) => (
                  <Button
                    key={hr.id}
                    type="button"
                    size="sm"
                    onClick={() => handleRunTask(t, hr.id)}
                  >
                    <Play className="mr-1.5 size-3.5" />
                    Run with {harnessDisplayName(hr.id)}
                  </Button>
                ))}
                <Button
                  type="button"
                  size="sm"
                  variant={runnableHarnesses.length ? "outline" : "default"}
                  onClick={() => copyPrompt(promptForAgentTask(t))}
                >
                  <Copy className="mr-1.5 size-3.5" />
                  Copy prompt
                </Button>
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
    </section>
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
        actions={
          <Button asChild variant="outline">
            <a href="#/studio">
              <Sparkles className="mr-1.5 size-4" />
              Open App Studio
            </a>
          </Button>
        }
      />

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {open.length > 0 ? (
        <ProposalsTable items={open} />
      ) : (
        <Card className="border-dashed">
          <CardContent className="py-8 text-center text-sm text-muted-foreground">
            Nothing waiting for approval right now. Build or tweak an app in{" "}
            <a href="#/studio" className="font-medium text-primary underline underline-offset-4">
              App Studio
            </a>{" "}
            and proposals will show up here.
          </CardContent>
        </Card>
      )}

      <QueuedTasksSection />

      {rest.length > 0 && (
        <section className="space-y-3">
          <h2 className="text-lg font-semibold tracking-tight">Earlier</h2>
          <ProposalsTable items={rest} />
        </section>
      )}
    </div>
  );
}

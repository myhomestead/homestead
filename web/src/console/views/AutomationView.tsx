import { useCallback, useEffect, useState } from "react";
import {
  Activity,
  Check,
  Clock,
  Copy,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  Server,
  Trash2,
  Webhook,
  Zap,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { EmptyState } from "@/components/shared/empty-state";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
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
import { Switch } from "@/components/ui/switch";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Textarea } from "@/components/ui/textarea";

const HOOK_EVENTS = [
  "before_create",
  "before_update",
  "before_delete",
  "after_create",
  "after_update",
  "after_delete",
  "after_proposal_create",
  "after_proposal_decide",
] as const;

const INVOCATION_STATUSES = [
  "all",
  "pending",
  "leased",
  "succeeded",
  "failed",
  "dead_letter",
  "timed_out",
] as const;

function statusBadgeVariant(status: string): "default" | "secondary" | "destructive" | "outline" {
  switch (status) {
    case "succeeded":
      return "default";
    case "failed":
    case "dead_letter":
    case "timed_out":
      return "destructive";
    case "leased":
      return "secondary";
    default:
      return "outline";
  }
}

export function AutomationView() {
  const { types, refreshTypes } = useHomestead();
  const [loading, setLoading] = useState(true);
  const [workers, setWorkers] = useState<any[]>([]);
  const [hooks, setHooks] = useState<any[]>([]);
  const [actions, setActions] = useState<any[]>([]);
  const [schedules, setSchedules] = useState<any[]>([]);
  const [invocations, setInvocations] = useState<any[]>([]);
  const [statusFilter, setStatusFilter] = useState<string>("all");

  // Revealed one-time worker token dialog
  const [revealedToken, setRevealedToken] = useState<{ id: string; token: string } | null>(null);
  const [copied, setCopied] = useState(false);

  // Create Worker dialog
  const [workerOpen, setWorkerOpen] = useState(false);
  const [workerId, setWorkerId] = useState("");
  const [workerName, setWorkerName] = useState("");
  const [workerDesc, setWorkerDesc] = useState("");
  const [savingWorker, setSavingWorker] = useState(false);

  // Create Hook dialog
  const [hookOpen, setHookOpen] = useState(false);
  const [hookId, setHookId] = useState("");
  const [hookCollection, setHookCollection] = useState("");
  const [hookEvent, setHookEvent] = useState<string>("before_create");
  const [hookTransport, setHookTransport] = useState<"pull" | "http" | "ai">("pull");
  const [hookWorkerId, setHookWorkerId] = useState("");
  const [hookUrl, setHookUrl] = useState("");
  const [hookSecret, setHookSecret] = useState("");
  const [hookAiPrompt, setHookAiPrompt] = useState("");
  const [hookAiTier, setHookAiTier] = useState<"fast" | "smart" | "vision">("fast");
  const [hookAiMode, setHookAiMode] = useState<"output" | "mutate" | "propose" | "record_create">("output");
  const [hookAiTargetCol, setHookAiTargetCol] = useState("");
  const [hookAiSchema, setHookAiSchema] = useState("");
  const [hookFailurePolicy, setHookFailurePolicy] = useState<"fail_closed" | "fail_open">("fail_closed");
  const [hookTokenMode, setHookTokenMode] = useState<"none" | "scoped" | "delegated_actor">("none");
  const [hookTokenScopes, setHookTokenScopes] = useState("");
  const [hookFilterCel, setHookFilterCel] = useState("");
  const [savingHook, setSavingHook] = useState(false);

  // Create Action dialog
  const [actionOpen, setActionOpen] = useState(false);
  const [actionName, setActionName] = useState("");
  const [actionScope, setActionScope] = useState<"collection" | "record" | "global">("collection");
  const [actionCollection, setActionCollection] = useState("");
  const [actionMode, setActionMode] = useState<"sync" | "async">("sync");
  const [actionTransport, setActionTransport] = useState<"pull" | "http" | "ai">("pull");
  const [actionWorkerId, setActionWorkerId] = useState("");
  const [actionUrl, setActionUrl] = useState("");
  const [actionSecret, setActionSecret] = useState("");
  const [actionAiPrompt, setActionAiPrompt] = useState("");
  const [actionAiTier, setActionAiTier] = useState<"fast" | "smart" | "vision">("fast");
  const [actionAiSchema, setActionAiSchema] = useState("");
  const [actionAllowCel, setActionAllowCel] = useState("actor.is_authenticated == true");
  const [actionProposalCel, setActionProposalCel] = useState("");
  const [actionDesc, setActionDesc] = useState("");
  const [actionExposeMcp, setActionExposeMcp] = useState(true);
  const [savingAction, setSavingAction] = useState(false);

  // Create Schedule dialog
  const [scheduleOpen, setScheduleOpen] = useState(false);
  const [scheduleId, setScheduleId] = useState("");
  const [scheduleName, setScheduleName] = useState("");
  const [scheduleCron, setScheduleCron] = useState("0 9 * * *");
  const [scheduleTargetKind, setScheduleTargetKind] = useState<"ai" | "action" | "worker" | "http">("ai");
  const [scheduleActionId, setScheduleActionId] = useState("");
  const [scheduleWorkerId, setScheduleWorkerId] = useState("");
  const [scheduleUrl, setScheduleUrl] = useState("");
  const [scheduleSecret, setScheduleSecret] = useState("");
  const [scheduleAiPrompt, setScheduleAiPrompt] = useState("");
  const [scheduleAiTier, setScheduleAiTier] = useState<"fast" | "smart" | "vision">("fast");
  const [scheduleAiMode, setScheduleAiMode] = useState<"output" | "propose" | "record_create">("output");
  const [scheduleAiTargetCol, setScheduleAiTargetCol] = useState("");
  const [scheduleInputJson, setScheduleInputJson] = useState("{}");
  const [savingSchedule, setSavingSchedule] = useState(false);

  // Test-Invoke Action dialog
  const [invokeTarget, setInvokeTarget] = useState<any | null>(null);
  const [invokeRecordId, setInvokeRecordId] = useState("");
  const [invokeInputJson, setInvokeInputJson] = useState("{}");
  const [invokeResult, setInvokeResult] = useState<string | null>(null);
  const [invoking, setInvoking] = useState(false);

  // Inspect Invocation dialog
  const [inspectedInv, setInspectedInv] = useState<any | null>(null);

  const loadAll = useCallback(async () => {
    setLoading(true);
    try {
      const invPath =
        statusFilter === "all"
          ? "invocations?limit=100"
          : `invocations?status=${encodeURIComponent(statusFilter)}&limit=100`;
      const [wRes, hRes, aRes, sRes, iRes] = await Promise.all([
        api("GET", "workers"),
        api("GET", "hooks"),
        api("GET", "actions"),
        api("GET", "schedules"),
        api("GET", invPath),
      ]);
      setWorkers(Array.isArray(wRes?.results) ? wRes.results : []);
      setHooks(Array.isArray(hRes?.results) ? hRes.results : []);
      setActions(Array.isArray(aRes?.results) ? aRes.results : []);
      setSchedules(Array.isArray(sRes?.results) ? sRes.results : []);
      setInvocations(Array.isArray(iRes?.results) ? iRes.results : []);
    } catch (e: any) {
      toast.error(e?.message || "Failed to load hooks and actions");
    } finally {
      setLoading(false);
    }
  }, [statusFilter]);

  useEffect(() => {
    refreshTypes();
  }, [refreshTypes]);

  useEffect(() => {
    loadAll();
  }, [loadAll]);

  const copyToken = async (tok: string) => {
    try {
      await navigator.clipboard.writeText(tok);
      setCopied(true);
      setTimeout(() => setCopied(false), 1800);
    } catch {
      toast.error("Copy failed");
    }
  };

  const handleCreateWorker = async () => {
    setSavingWorker(true);
    try {
      const body: Record<string, unknown> = {
        display_name: workerName.trim(),
        description: workerDesc.trim(),
      };
      if (workerId.trim()) body.id = workerId.trim();
      const res = await api("POST", "workers", body);
      setWorkerOpen(false);
      setWorkerId("");
      setWorkerName("");
      setWorkerDesc("");
      if (res?.token && res?.worker?.id) {
        setRevealedToken({ id: res.worker.id, token: res.token });
      }
      toast.success(`Worker "${res?.worker?.id || "created"}" created`);
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not create worker");
    } finally {
      setSavingWorker(false);
    }
  };

  const handleRotateWorkerToken = async (id: string) => {
    try {
      const res = await api("POST", `workers/${encodeURIComponent(id)}:rotateToken`, {});
      if (res?.token) {
        setRevealedToken({ id, token: res.token });
      }
      toast.success(`Rotated token for workers/${id}`);
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not rotate token");
    }
  };

  const handleToggleWorker = async (w: any) => {
    try {
      await api("PATCH", `workers/${encodeURIComponent(w.id)}`, { disabled: !w.disabled });
      toast.success(w.disabled ? `Enabled workers/${w.id}` : `Disabled workers/${w.id}`);
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not update worker");
    }
  };

  const handleDeleteWorker = async (id: string) => {
    try {
      await api("DELETE", `workers/${encodeURIComponent(id)}`);
      toast.success(`Deleted workers/${id}`);
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not delete worker");
    }
  };

  const handleCreateHook = async () => {
    setSavingHook(true);
    try {
      const body: Record<string, unknown> = {
        collection: hookCollection.trim(),
        event: hookEvent,
        transport: hookTransport,
        failure_policy: hookFailurePolicy,
        token_mode: hookTokenMode,
      };
      if (hookId.trim()) body.id = hookId.trim();
      if (hookFilterCel.trim()) body.filter_cel = hookFilterCel.trim();
      if (hookTransport === "pull") {
        body.worker_id = hookWorkerId.trim();
      } else if (hookTransport === "http") {
        body.http_url = hookUrl.trim();
        if (hookSecret.trim()) body.http_secret = hookSecret.trim();
      } else {
        const aiCfg: Record<string, unknown> = {
          prompt: hookAiPrompt.trim(),
          tier: hookAiTier,
          mode: hookAiMode,
        };
        if (hookAiTargetCol.trim()) aiCfg.target_collection = hookAiTargetCol.trim();
        if (hookAiSchema.trim()) aiCfg.output_schema = JSON.parse(hookAiSchema);
        body.ai_config = aiCfg;
      }
      if (hookTokenScopes.trim()) {
        body.token_scopes = hookTokenScopes
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean);
      }
      const created = await api("POST", "hooks", body);
      setHookOpen(false);
      setHookId("");
      setHookUrl("");
      setHookSecret("");
      setHookAiPrompt("");
      setHookAiTargetCol("");
      setHookAiSchema("");
      setHookFilterCel("");
      setHookTokenScopes("");
      toast.success(`Hook "${created?.id}" created`);
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not create hook");
    } finally {
      setSavingHook(false);
    }
  };

  const handleToggleHook = async (h: any) => {
    try {
      await api("PATCH", `hooks/${encodeURIComponent(h.id)}`, { enabled: !h.enabled });
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not update hook");
    }
  };

  const handleDeleteHook = async (id: string) => {
    try {
      await api("DELETE", `hooks/${encodeURIComponent(id)}`);
      toast.success(`Deleted hooks/${id}`);
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not delete hook");
    }
  };

  const handleCreateAction = async () => {
    setSavingAction(true);
    try {
      const body: Record<string, unknown> = {
        name: actionName.trim(),
        scope: actionScope,
        execution_mode: actionMode,
        transport: actionTransport,
        allow_cel: actionAllowCel.trim() || "actor.is_authenticated == true",
        description: actionDesc.trim(),
        expose_mcp: actionExposeMcp,
      };
      if (actionScope !== "global") {
        body.collection = actionCollection.trim();
      }
      if (actionProposalCel.trim()) {
        body.require_proposal_cel = actionProposalCel.trim();
      }
      if (actionTransport === "pull") {
        body.worker_id = actionWorkerId.trim();
      } else if (actionTransport === "http") {
        body.http_url = actionUrl.trim();
        if (actionSecret.trim()) body.http_secret = actionSecret.trim();
      } else {
        const aiCfg: Record<string, unknown> = {
          prompt: actionAiPrompt.trim(),
          tier: actionAiTier,
          mode: "output",
        };
        if (actionAiSchema.trim()) aiCfg.output_schema = JSON.parse(actionAiSchema);
        body.ai_config = aiCfg;
      }
      const created = await api("POST", "actions", body);
      setActionOpen(false);
      setActionName("");
      setActionDesc("");
      setActionUrl("");
      setActionSecret("");
      setActionAiPrompt("");
      setActionAiSchema("");
      setActionProposalCel("");
      toast.success(`Action "${created?.id}" created`);
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not create action");
    } finally {
      setSavingAction(false);
    }
  };

  const handleDeleteAction = async (id: string) => {
    try {
      await api("DELETE", `actions/${encodeURIComponent(id)}`);
      toast.success(`Deleted actions/${id}`);
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not delete action");
    }
  };

  const handleCreateSchedule = async () => {
    setSavingSchedule(true);
    try {
      const body: Record<string, unknown> = {
        cron_expr: scheduleCron.trim(),
        display_name: scheduleName.trim(),
        target_kind: scheduleTargetKind,
        input: JSON.parse(scheduleInputJson || "{}"),
      };
      if (scheduleId.trim()) body.id = scheduleId.trim();
      if (scheduleTargetKind === "action") {
        body.action_id = scheduleActionId.trim();
      } else if (scheduleTargetKind === "worker") {
        body.worker_id = scheduleWorkerId.trim();
      } else if (scheduleTargetKind === "http") {
        body.http_url = scheduleUrl.trim();
        if (scheduleSecret.trim()) body.http_secret = scheduleSecret.trim();
      } else {
        const aiCfg: Record<string, unknown> = {
          prompt: scheduleAiPrompt.trim(),
          tier: scheduleAiTier,
          mode: scheduleAiMode,
        };
        if (scheduleAiTargetCol.trim()) aiCfg.target_collection = scheduleAiTargetCol.trim();
        body.ai_config = aiCfg;
      }
      const created = await api("POST", "schedules", body);
      setScheduleOpen(false);
      setScheduleId("");
      setScheduleName("");
      setScheduleUrl("");
      setScheduleSecret("");
      setScheduleAiPrompt("");
      setScheduleAiTargetCol("");
      setScheduleInputJson("{}");
      toast.success(`Schedule "${created?.id}" created`);
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not create schedule");
    } finally {
      setSavingSchedule(false);
    }
  };

  const handleToggleSchedule = async (s: any) => {
    try {
      await api("PATCH", `schedules/${encodeURIComponent(s.id)}`, { enabled: !s.enabled });
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not update schedule");
    }
  };

  const handleTriggerSchedule = async (id: string) => {
    try {
      await api("POST", `schedules/${encodeURIComponent(id)}:trigger`, {});
      toast.success(`Triggered schedules/${id}`);
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not trigger schedule");
    }
  };

  const handleDeleteSchedule = async (id: string) => {
    try {
      await api("DELETE", `schedules/${encodeURIComponent(id)}`);
      toast.success(`Deleted schedules/${id}`);
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not delete schedule");
    }
  };

  const handleInvokeAction = async () => {
    if (!invokeTarget) return;
    setInvoking(true);
    setInvokeResult(null);
    try {
      const parsedInput = JSON.parse(invokeInputJson || "{}");
      let path = `actions/${encodeURIComponent(invokeTarget.id)}:invoke`;
      if (invokeTarget.scope === "collection" && invokeTarget.collection) {
        path = `${invokeTarget.collection}:${encodeURIComponent(invokeTarget.name)}`;
      } else if (invokeTarget.scope === "record" && invokeTarget.collection) {
        if (!invokeRecordId.trim()) {
          toast.error("Record ID is required for record-scoped actions");
          setInvoking(false);
          return;
        }
        path = `${invokeTarget.collection}/${encodeURIComponent(invokeRecordId.trim())}:${encodeURIComponent(invokeTarget.name)}`;
      }
      const res = await api("POST", path, parsedInput);
      setInvokeResult(JSON.stringify(res, null, 2));
      toast.success("Action invoked");
      await loadAll();
    } catch (e: any) {
      setInvokeResult(JSON.stringify({ error: e?.message || String(e) }, null, 2));
      toast.error(e?.message || "Action invocation failed");
    } finally {
      setInvoking(false);
    }
  };

  const handleReplay = async (id: string) => {
    try {
      await api("POST", `invocations/${encodeURIComponent(id)}:replay`, {});
      toast.success(`Re-queued invocations/${id}`);
      await loadAll();
    } catch (e: any) {
      toast.error(e?.message || "Could not replay invocation");
    }
  };

  const collectionNames = types.map((t: any) => t.name).filter(Boolean);
  const deadLetters = invocations.filter(
    (i) => i.status === "dead_letter" || i.status === "failed" || i.status === "timed_out",
  ).length;

  return (
    <div className="space-y-6">
      <PageHeader
        title="Hooks & Actions"
        description="Connect workers and webhooks to hooks and actions."
        actions={
          <Button variant="outline" size="sm" onClick={loadAll} disabled={loading}>
            <RefreshCw className={`mr-1.5 size-3.5 ${loading ? "animate-spin" : ""}`} />
            Refresh
          </Button>
        }
      />

      <Tabs defaultValue="workers" className="space-y-4">
        <TabsList>
          <TabsTrigger value="workers" className="gap-1.5">
            <Server className="size-3.5" />
            Workers ({workers.length})
          </TabsTrigger>
          <TabsTrigger value="hooks" className="gap-1.5">
            <Webhook className="size-3.5" />
            Lifecycle Hooks ({hooks.length})
          </TabsTrigger>
          <TabsTrigger value="actions" className="gap-1.5">
            <Zap className="size-3.5" />
            Custom Actions ({actions.length})
          </TabsTrigger>
          <TabsTrigger value="schedules" className="gap-1.5">
            <Clock className="size-3.5" />
            Schedules ({schedules.length})
          </TabsTrigger>
          <TabsTrigger value="invocations" className="gap-1.5">
            <Activity className="size-3.5" />
            Invocations
            {deadLetters > 0 && (
              <Badge variant="destructive" className="ml-1 h-4 px-1 text-[10px]">
                {deadLetters}
              </Badge>
            )}
          </TabsTrigger>
        </TabsList>

        {/* Workers Tab */}
        <TabsContent value="workers" className="space-y-4">
          <Card>
            <CardHeader className="flex flex-row items-center justify-between gap-4">
              <div>
                <CardTitle>Pull Workers</CardTitle>
                <CardDescription>
                  Run hooks and actions without a public URL.
                </CardDescription>
              </div>
              <Button size="sm" onClick={() => setWorkerOpen(true)}>
                <Plus className="mr-1.5 size-3.5" />
                New Worker
              </Button>
            </CardHeader>
            <CardContent>
              {loading ? (
                <Skeleton className="h-24 w-full" />
              ) : workers.length === 0 ? (
                <EmptyState
                  icon={<Server className="size-6" />}
                  title="No pull workers yet"
                  detail="Create a worker to get an hbw_ token for your TypeScript, Python, Go, or Rust process."
                  action={
                    <Button size="sm" onClick={() => setWorkerOpen(true)}>
                      <Plus className="mr-1.5 size-3.5" />
                      Create Worker
                    </Button>
                  }
                />
              ) : (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Worker</TableHead>
                      <TableHead>Status</TableHead>
                      <TableHead>Last Heartbeat</TableHead>
                      <TableHead className="text-right">Actions</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {workers.map((w) => (
                      <TableRow key={w.id}>
                        <TableCell>
                          <div className="font-medium font-mono text-sm">{w.id}</div>
                          {w.display_name && (
                            <div className="text-xs text-muted-foreground">{w.display_name}</div>
                          )}
                        </TableCell>
                        <TableCell>
                          {w.disabled ? (
                            <Badge variant="outline">Disabled</Badge>
                          ) : w.online ? (
                            <Badge variant="default">Online</Badge>
                          ) : (
                            <Badge variant="secondary">Offline</Badge>
                          )}
                        </TableCell>
                        <TableCell className="text-xs text-muted-foreground">
                          {w.last_heartbeat_time ? when(w.last_heartbeat_time) : "Never"}
                        </TableCell>
                        <TableCell className="text-right space-x-2">
                          <Switch
                            checked={!w.disabled}
                            onCheckedChange={() => handleToggleWorker(w)}
                            aria-label={`Toggle ${w.id}`}
                          />
                          <Button
                            variant="outline"
                            size="sm"
                            onClick={() => handleRotateWorkerToken(w.id)}
                          >
                            Rotate Token
                          </Button>
                          <Button
                            variant="ghost"
                            size="icon"
                            onClick={() => handleDeleteWorker(w.id)}
                            aria-label={`Delete ${w.id}`}
                          >
                            <Trash2 className="size-4 text-destructive" />
                          </Button>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )}
            </CardContent>
          </Card>
        </TabsContent>

        {/* Lifecycle Hooks Tab */}
        <TabsContent value="hooks" className="space-y-4">
          <Card>
            <CardHeader className="flex flex-row items-center justify-between gap-4">
              <div>
                <CardTitle>Lifecycle Hooks</CardTitle>
                <CardDescription>
                  Run logic before or after records change.
                </CardDescription>
              </div>
              <Button size="sm" onClick={() => setHookOpen(true)}>
                <Plus className="mr-1.5 size-3.5" />
                New Hook
              </Button>
            </CardHeader>
            <CardContent>
              {loading ? (
                <Skeleton className="h-24 w-full" />
              ) : hooks.length === 0 ? (
                <EmptyState
                  icon={<Webhook className="size-6" />}
                  title="No lifecycle hooks configured"
                  detail="Attach a before_* or after_* hook to any collection to validate, enrich, escalate, or react to CRUD writes."
                  action={
                    <Button size="sm" onClick={() => setHookOpen(true)}>
                      <Plus className="mr-1.5 size-3.5" />
                      Create Hook
                    </Button>
                  }
                />
              ) : (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>ID</TableHead>
                      <TableHead>Collection &amp; Event</TableHead>
                      <TableHead>Target</TableHead>
                      <TableHead>Policy</TableHead>
                      <TableHead className="text-right">Enabled</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {hooks.map((h) => (
                      <TableRow key={h.id}>
                        <TableCell className="font-mono text-sm">{h.id}</TableCell>
                        <TableCell>
                          <div className="flex items-center gap-1.5">
                            <Badge variant="outline" className="font-mono">
                              {h.collection}
                            </Badge>
                            <Badge variant={String(h.event).startsWith("before_") ? "default" : "secondary"}>
                              {h.event}
                            </Badge>
                          </div>
                        </TableCell>
                        <TableCell className="text-xs font-mono text-muted-foreground">
                          {h.transport === "pull"
                            ? `workers/${h.worker_id}`
                            : h.transport === "ai"
                              ? `ai (${h.ai_config?.tier || "fast"} · ${h.ai_config?.mode || "output"})`
                              : h.http_url}
                        </TableCell>
                        <TableCell className="text-xs text-muted-foreground">
                          {h.failure_policy} · {h.timeout_ms}ms
                        </TableCell>
                        <TableCell className="text-right space-x-2">
                          <Switch
                            checked={Boolean(h.enabled)}
                            onCheckedChange={() => handleToggleHook(h)}
                            aria-label={`Toggle hook ${h.id}`}
                          />
                          <Button
                            variant="ghost"
                            size="icon"
                            onClick={() => handleDeleteHook(h.id)}
                            aria-label={`Delete hook ${h.id}`}
                          >
                            <Trash2 className="size-4 text-destructive" />
                          </Button>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )}
            </CardContent>
          </Card>
        </TabsContent>

        {/* Custom Actions Tab */}
        <TabsContent value="actions" className="space-y-4">
          <Card>
            <CardHeader className="flex flex-row items-center justify-between gap-4">
              <div>
                <CardTitle>Custom Actions</CardTitle>
                <CardDescription>
                  Add typed operations for apps and agents.
                </CardDescription>
              </div>
              <Button size="sm" onClick={() => setActionOpen(true)}>
                <Plus className="mr-1.5 size-3.5" />
                New Action
              </Button>
            </CardHeader>
            <CardContent>
              {loading ? (
                <Skeleton className="h-24 w-full" />
              ) : actions.length === 0 ? (
                <EmptyState
                  icon={<Zap className="size-6" />}
                  title="No custom actions yet"
                  detail="Register a collection, record, or global action backed by a Pull Worker, Direct HTTP URL, or built-in AI."
                  action={
                    <Button size="sm" onClick={() => setActionOpen(true)}>
                      <Plus className="mr-1.5 size-3.5" />
                      Create Action
                    </Button>
                  }
                />
              ) : (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Action</TableHead>
                      <TableHead>Route</TableHead>
                      <TableHead>Mode &amp; MCP</TableHead>
                      <TableHead>Target</TableHead>
                      <TableHead className="text-right">Controls</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {actions.map((a) => {
                      const route =
                        a.scope === "record"
                          ? `POST /v1/${a.collection}/{id}:${a.name}`
                          : a.scope === "collection"
                            ? `POST /v1/${a.collection}:${a.name}`
                            : `POST /v1/actions/${a.id}:invoke`;
                      return (
                        <TableRow key={a.id}>
                          <TableCell>
                            <div className="font-mono text-sm font-medium">{a.id}</div>
                            {a.description && (
                              <div className="text-xs text-muted-foreground">{a.description}</div>
                            )}
                          </TableCell>
                          <TableCell className="font-mono text-xs">{route}</TableCell>
                          <TableCell className="space-x-1">
                            <Badge variant="outline">{a.execution_mode}</Badge>
                            {a.expose_mcp && <Badge variant="secondary">MCP</Badge>}
                          </TableCell>
                          <TableCell className="font-mono text-xs text-muted-foreground">
                            {a.transport === "pull"
                              ? `workers/${a.worker_id}`
                              : a.transport === "ai"
                                ? `ai (${a.ai_config?.tier || "fast"})`
                                : a.http_url}
                          </TableCell>
                          <TableCell className="text-right space-x-1">
                            <Button
                              variant="outline"
                              size="sm"
                              onClick={() => {
                                setInvokeTarget(a);
                                setInvokeRecordId("");
                                setInvokeInputJson("{}");
                                setInvokeResult(null);
                              }}
                            >
                              <Play className="mr-1 size-3" />
                              Invoke
                            </Button>
                            <Button
                              variant="ghost"
                              size="icon"
                              onClick={() => handleDeleteAction(a.id)}
                              aria-label={`Delete action ${a.id}`}
                            >
                              <Trash2 className="size-4 text-destructive" />
                            </Button>
                          </TableCell>
                        </TableRow>
                      );
                    })}
                  </TableBody>
                </Table>
              )}
            </CardContent>
          </Card>
        </TabsContent>

        {/* Schedules Tab */}
        <TabsContent value="schedules" className="space-y-4">
          <Card>
            <CardHeader className="flex flex-row items-center justify-between gap-4">
              <div>
                <CardTitle>Scheduled Triggers</CardTitle>
                <CardDescription>
                  Run AI prompts, actions, workers, or webhooks on a cron schedule.
                </CardDescription>
              </div>
              <Button size="sm" onClick={() => setScheduleOpen(true)}>
                <Plus className="mr-1.5 size-3.5" />
                New Schedule
              </Button>
            </CardHeader>
            <CardContent>
              {loading ? (
                <Skeleton className="h-24 w-full" />
              ) : schedules.length === 0 ? (
                <EmptyState
                  icon={<Clock className="size-6" />}
                  title="No scheduled triggers yet"
                  detail="Schedule recurring proactive agent jobs using 5-field cron expressions (UTC) or @hourly / @daily."
                  action={
                    <Button size="sm" onClick={() => setScheduleOpen(true)}>
                      <Plus className="mr-1.5 size-3.5" />
                      Create Schedule
                    </Button>
                  }
                />
              ) : (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Schedule</TableHead>
                      <TableHead>Cron (UTC)</TableHead>
                      <TableHead>Target</TableHead>
                      <TableHead>Next Run</TableHead>
                      <TableHead className="text-right">Controls</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {schedules.map((s) => (
                      <TableRow key={s.id}>
                        <TableCell>
                          <div className="font-mono text-sm font-medium">{s.id}</div>
                          {s.display_name && (
                            <div className="text-xs text-muted-foreground">{s.display_name}</div>
                          )}
                        </TableCell>
                        <TableCell className="font-mono text-xs">{s.cron_expr}</TableCell>
                        <TableCell className="font-mono text-xs text-muted-foreground">
                          {s.target_kind === "action"
                            ? `actions/${s.action_id}`
                            : s.target_kind === "worker"
                              ? `workers/${s.worker_id}`
                              : s.target_kind === "ai"
                                ? `ai (${s.ai_config?.tier || "fast"} · ${s.ai_config?.mode || "output"})`
                                : s.http_url}
                        </TableCell>
                        <TableCell className="text-xs text-muted-foreground">
                          {s.next_run_time ? when(s.next_run_time) : "—"}
                        </TableCell>
                        <TableCell className="text-right space-x-1">
                          <Switch
                            checked={Boolean(s.enabled)}
                            onCheckedChange={() => handleToggleSchedule(s)}
                            aria-label={`Toggle schedule ${s.id}`}
                          />
                          <Button
                            variant="outline"
                            size="sm"
                            onClick={() => handleTriggerSchedule(s.id)}
                          >
                            <Play className="mr-1 size-3" />
                            Run Now
                          </Button>
                          <Button
                            variant="ghost"
                            size="icon"
                            onClick={() => handleDeleteSchedule(s.id)}
                            aria-label={`Delete schedule ${s.id}`}
                          >
                            <Trash2 className="size-4 text-destructive" />
                          </Button>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              )}
            </CardContent>
          </Card>
        </TabsContent>

        {/* Invocations & Dead-Letter Queue Tab */}
        <TabsContent value="invocations" className="space-y-4">
          <Card>
            <CardHeader className="flex flex-row items-center justify-between gap-4">
              <div>
                <CardTitle>Invocations &amp; Dead-Letter Queue</CardTitle>
                <CardDescription>
                  Review invocations and retry failed runs.
                </CardDescription>
              </div>
              <div className="w-44">
                <Select value={statusFilter} onValueChange={setStatusFilter}>
                  <SelectTrigger>
                    <SelectValue placeholder="Filter status" />
                  </SelectTrigger>
                  <SelectContent>
                    {INVOCATION_STATUSES.map((st) => (
                      <SelectItem key={st} value={st}>
                        {st === "all" ? "All statuses" : st}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </CardHeader>
            <CardContent>
              {loading ? (
                <Skeleton className="h-24 w-full" />
              ) : invocations.length === 0 ? (
                <EmptyState
                  icon={<Activity className="size-6" />}
                  title="No invocations yet"
                  detail="Hook and action executions will appear here with payloads, latency, and retry status."
                />
              ) : (
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>ID</TableHead>
                      <TableHead>Target</TableHead>
                      <TableHead>Status</TableHead>
                      <TableHead>Attempts</TableHead>
                      <TableHead>Created</TableHead>
                      <TableHead className="text-right">Controls</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {invocations.map((inv) => {
                      const canReplay =
                        inv.mode === "async" &&
                        ["failed", "dead_letter", "timed_out"].includes(inv.status);
                      return (
                        <TableRow key={inv.id}>
                          <TableCell className="font-mono text-xs">{inv.id}</TableCell>
                          <TableCell className="text-xs">
                            <span className="font-mono">
                              {inv.target_kind}/{inv.target_id}
                            </span>
                            <span className="ml-1.5 text-muted-foreground">({inv.kind})</span>
                          </TableCell>
                          <TableCell>
                            <Badge variant={statusBadgeVariant(inv.status)}>{inv.status}</Badge>
                          </TableCell>
                          <TableCell className="text-xs text-muted-foreground">
                            {inv.attempt}/{inv.max_attempts}
                          </TableCell>
                          <TableCell className="text-xs text-muted-foreground">
                            {when(inv.create_time)}
                          </TableCell>
                          <TableCell className="text-right space-x-1">
                            <Button
                              variant="ghost"
                              size="sm"
                              onClick={() => setInspectedInv(inv)}
                            >
                              Inspect
                            </Button>
                            {canReplay && (
                              <Button
                                variant="outline"
                                size="sm"
                                onClick={() => handleReplay(inv.id)}
                              >
                                <RotateCcw className="mr-1 size-3" />
                                Replay
                              </Button>
                            )}
                          </TableCell>
                        </TableRow>
                      );
                    })}
                  </TableBody>
                </Table>
              )}
            </CardContent>
          </Card>
        </TabsContent>
      </Tabs>

      {/* Revealed One-Time Worker Token Dialog */}
      <Dialog open={Boolean(revealedToken)} onOpenChange={(o) => !o && setRevealedToken(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Worker Token Created</DialogTitle>
            <DialogDescription>
              Copy this token for <span className="font-mono">workers/{revealedToken?.id}</span> now. It will not be shown again.
            </DialogDescription>
          </DialogHeader>
          <div className="flex items-center gap-2 rounded-lg border bg-muted/40 p-3 font-mono text-xs break-all">
            <span className="flex-1">{revealedToken?.token}</span>
            <Button
              variant="outline"
              size="sm"
              onClick={() => revealedToken && copyToken(revealedToken.token)}
            >
              {copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
            </Button>
          </div>
          <DialogFooter>
            <Button onClick={() => setRevealedToken(null)}>Done</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Create Worker Dialog */}
      <Dialog open={workerOpen} onOpenChange={setWorkerOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Create Pull Worker</DialogTitle>
            <DialogDescription>
              Creates a worker identity and issues a revocable <code className="font-mono">hbw_</code> bearer token.
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-3">
            <div className="space-y-1">
              <Label>Worker ID (optional slug)</Label>
              <Input
                placeholder="billing-service"
                value={workerId}
                onChange={(e) => setWorkerId(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label>Display Name</Label>
              <Input
                placeholder="Billing Service"
                value={workerName}
                onChange={(e) => setWorkerName(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label>Description</Label>
              <Input
                placeholder="Validates invoices and sends receipts"
                value={workerDesc}
                onChange={(e) => setWorkerDesc(e.target.value)}
              />
            </div>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setWorkerOpen(false)}>
              Cancel
            </Button>
            <Button onClick={handleCreateWorker} disabled={savingWorker}>
              {savingWorker ? "Creating..." : "Create Worker"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Create Hook Dialog */}
      <Dialog open={hookOpen} onOpenChange={setHookOpen}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>Create Lifecycle Hook</DialogTitle>
            <DialogDescription>
              Intercept CRUD writes synchronously with <code className="font-mono">before_*</code> or react durably with <code className="font-mono">after_*</code>.
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-3">
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <Label>Collection</Label>
                <Input
                  placeholder={collectionNames[0] || "invoices"}
                  value={hookCollection}
                  onChange={(e) => setHookCollection(e.target.value)}
                  list="automation-collections"
                />
                <datalist id="automation-collections">
                  {collectionNames.map((c: string) => (
                    <option key={c} value={c} />
                  ))}
                  <option value="*" />
                </datalist>
              </div>
              <div className="space-y-1">
                <Label>Event</Label>
                <Select value={hookEvent} onValueChange={setHookEvent}>
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {HOOK_EVENTS.map((ev) => (
                      <SelectItem key={ev} value={ev}>
                        {ev}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </div>
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <Label>Hook ID (optional)</Label>
                <Input
                  placeholder="invoice-totals"
                  value={hookId}
                  onChange={(e) => setHookId(e.target.value)}
                />
              </div>
              <div className="space-y-1">
                <Label>Transport</Label>
                <Select
                  value={hookTransport}
                  onValueChange={(v) => setHookTransport(v as "pull" | "http" | "ai")}
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="pull">Pull Worker</SelectItem>
                    <SelectItem value="http">Direct HTTP</SelectItem>
                    <SelectItem value="ai">Built-in AI (zero worker)</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            </div>
            {hookTransport === "pull" ? (
              <div className="space-y-1">
                <Label>Worker ID</Label>
                <Input
                  placeholder={workers[0]?.id || "billing-service"}
                  value={hookWorkerId}
                  onChange={(e) => setHookWorkerId(e.target.value)}
                />
              </div>
            ) : hookTransport === "http" ? (
              <div className="grid grid-cols-2 gap-3">
                <div className="space-y-1">
                  <Label>HTTP URL</Label>
                  <Input
                    placeholder="https://hooks.example.com/invoices"
                    value={hookUrl}
                    onChange={(e) => setHookUrl(e.target.value)}
                  />
                </div>
                <div className="space-y-1">
                  <Label>HMAC Secret (optional)</Label>
                  <Input
                    type="password"
                    placeholder="whsec_..."
                    value={hookSecret}
                    onChange={(e) => setHookSecret(e.target.value)}
                  />
                </div>
              </div>
            ) : (
              <div className="space-y-2 rounded-md border bg-muted/30 p-3">
                <div className="space-y-1">
                  <Label>AI Prompt Template</Label>
                  <Textarea
                    rows={3}
                    placeholder="Categorize this expense: {{record.description}} (${{record.amount}})"
                    value={hookAiPrompt}
                    onChange={(e) => setHookAiPrompt(e.target.value)}
                  />
                </div>
                <div className="grid grid-cols-2 gap-3">
                  <div className="space-y-1">
                    <Label>AI Tier</Label>
                    <Select
                      value={hookAiTier}
                      onValueChange={(v) => setHookAiTier(v as "fast" | "smart" | "vision")}
                    >
                      <SelectTrigger>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="fast">fast</SelectItem>
                        <SelectItem value="smart">smart</SelectItem>
                        <SelectItem value="vision">vision</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                  <div className="space-y-1">
                    <Label>AI Mode</Label>
                    <Select
                      value={hookAiMode}
                      onValueChange={(v) =>
                        setHookAiMode(v as "output" | "mutate" | "propose" | "record_create")
                      }
                    >
                      <SelectTrigger>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="output">output</SelectItem>
                        <SelectItem value="mutate">mutate (before_*)</SelectItem>
                        <SelectItem value="propose">propose (after_*)</SelectItem>
                        <SelectItem value="record_create">record_create (after_*)</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                </div>
                {(hookAiMode === "propose" || hookAiMode === "record_create") && (
                  <div className="space-y-1">
                    <Label>Target Collection</Label>
                    <Input
                      placeholder={collectionNames[0] || "alerts"}
                      value={hookAiTargetCol}
                      onChange={(e) => setHookAiTargetCol(e.target.value)}
                    />
                  </div>
                )}
                <div className="space-y-1">
                  <Label>Output JSON Schema (optional)</Label>
                  <Textarea
                    rows={2}
                    className="font-mono text-xs"
                    placeholder='{"type":"object","properties":{"category":{"type":"string"}}}'
                    value={hookAiSchema}
                    onChange={(e) => setHookAiSchema(e.target.value)}
                  />
                </div>
              </div>
            )}
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <Label>Failure Policy</Label>
                <Select
                  value={hookFailurePolicy}
                  onValueChange={(v) => setHookFailurePolicy(v as "fail_closed" | "fail_open")}
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="fail_closed">fail_closed</SelectItem>
                    <SelectItem value="fail_open">fail_open</SelectItem>
                  </SelectContent>
                </Select>
              </div>
              <div className="space-y-1">
                <Label>Invocation Token Mode</Label>
                <Select
                  value={hookTokenMode}
                  onValueChange={(v) => setHookTokenMode(v as "none" | "scoped" | "delegated_actor")}
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="none">none</SelectItem>
                    <SelectItem value="scoped">scoped</SelectItem>
                    <SelectItem value="delegated_actor">delegated_actor</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            </div>
            {hookTokenMode !== "none" && (
              <div className="space-y-1">
                <Label>Token Scopes (comma-separated)</Label>
                <Input
                  placeholder="audit_events:write, invoices:read"
                  value={hookTokenScopes}
                  onChange={(e) => setHookTokenScopes(e.target.value)}
                />
              </div>
            )}
            <div className="space-y-1">
              <Label>Filter CEL (optional)</Label>
              <Input
                placeholder="actor.is_agent == true"
                value={hookFilterCel}
                onChange={(e) => setHookFilterCel(e.target.value)}
              />
            </div>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setHookOpen(false)}>
              Cancel
            </Button>
            <Button onClick={handleCreateHook} disabled={savingHook}>
              {savingHook ? "Creating..." : "Create Hook"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Create Action Dialog */}
      <Dialog open={actionOpen} onOpenChange={setActionOpen}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>Create Custom Action</DialogTitle>
            <DialogDescription>
              Register a typed domain action automatically exposed in REST, OpenAPI, SDK, CLI, and MCP.
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-3">
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <Label>Action Name</Label>
                <Input
                  placeholder="void"
                  value={actionName}
                  onChange={(e) => setActionName(e.target.value)}
                />
              </div>
              <div className="space-y-1">
                <Label>Scope</Label>
                <Select
                  value={actionScope}
                  onValueChange={(v) => setActionScope(v as "collection" | "record" | "global")}
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="collection">collection</SelectItem>
                    <SelectItem value="record">record</SelectItem>
                    <SelectItem value="global">global</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            </div>
            {actionScope !== "global" && (
              <div className="space-y-1">
                <Label>Collection</Label>
                <Input
                  placeholder={collectionNames[0] || "invoices"}
                  value={actionCollection}
                  onChange={(e) => setActionCollection(e.target.value)}
                />
              </div>
            )}
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <Label>Execution Mode</Label>
                <Select
                  value={actionMode}
                  onValueChange={(v) => setActionMode(v as "sync" | "async")}
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="sync">sync (200 OK)</SelectItem>
                    <SelectItem value="async">async (202 Operation)</SelectItem>
                  </SelectContent>
                </Select>
              </div>
              <div className="space-y-1">
                <Label>Transport</Label>
                <Select
                  value={actionTransport}
                  onValueChange={(v) => setActionTransport(v as "pull" | "http" | "ai")}
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="pull">Pull Worker</SelectItem>
                    <SelectItem value="http">Direct HTTP</SelectItem>
                    <SelectItem value="ai">Built-in AI (zero worker)</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            </div>
            {actionTransport === "pull" ? (
              <div className="space-y-1">
                <Label>Worker ID</Label>
                <Input
                  placeholder={workers[0]?.id || "billing-service"}
                  value={actionWorkerId}
                  onChange={(e) => setActionWorkerId(e.target.value)}
                />
              </div>
            ) : actionTransport === "http" ? (
              <div className="grid grid-cols-2 gap-3">
                <div className="space-y-1">
                  <Label>HTTP URL</Label>
                  <Input
                    placeholder="https://api.example.com/actions/void"
                    value={actionUrl}
                    onChange={(e) => setActionUrl(e.target.value)}
                  />
                </div>
                <div className="space-y-1">
                  <Label>HMAC Secret (optional)</Label>
                  <Input
                    type="password"
                    value={actionSecret}
                    onChange={(e) => setActionSecret(e.target.value)}
                  />
                </div>
              </div>
            ) : (
              <div className="space-y-2 rounded-md border bg-muted/30 p-3">
                <div className="space-y-1">
                  <Label>AI Prompt Template</Label>
                  <Textarea
                    rows={3}
                    placeholder="Summarize {{record.title}} with context {{input.focus}}"
                    value={actionAiPrompt}
                    onChange={(e) => setActionAiPrompt(e.target.value)}
                  />
                </div>
                <div className="space-y-1">
                  <Label>AI Tier</Label>
                  <Select
                    value={actionAiTier}
                    onValueChange={(v) => setActionAiTier(v as "fast" | "smart" | "vision")}
                  >
                    <SelectTrigger>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="fast">fast</SelectItem>
                      <SelectItem value="smart">smart</SelectItem>
                      <SelectItem value="vision">vision</SelectItem>
                    </SelectContent>
                  </Select>
                </div>
                <div className="space-y-1">
                  <Label>Output JSON Schema (optional)</Label>
                  <Textarea
                    rows={2}
                    className="font-mono text-xs"
                    placeholder='{"type":"object","properties":{"summary":{"type":"string"}}}'
                    value={actionAiSchema}
                    onChange={(e) => setActionAiSchema(e.target.value)}
                  />
                </div>
              </div>
            )}
            <div className="space-y-1">
              <Label>Allow CEL</Label>
              <Input
                value={actionAllowCel}
                onChange={(e) => setActionAllowCel(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label>Require Proposal CEL (optional)</Label>
              <Input
                placeholder="actor.is_agent == true"
                value={actionProposalCel}
                onChange={(e) => setActionProposalCel(e.target.value)}
              />
            </div>
            <div className="space-y-1">
              <Label>Description</Label>
              <Input
                placeholder="Voids an invoice and notifies billing"
                value={actionDesc}
                onChange={(e) => setActionDesc(e.target.value)}
              />
            </div>
            <div className="flex items-center justify-between pt-1">
              <Label>Expose as MCP Tool</Label>
              <Switch checked={actionExposeMcp} onCheckedChange={setActionExposeMcp} />
            </div>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setActionOpen(false)}>
              Cancel
            </Button>
            <Button onClick={handleCreateAction} disabled={savingAction}>
              {savingAction ? "Creating..." : "Create Action"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Create Schedule Dialog */}
      <Dialog open={scheduleOpen} onOpenChange={setScheduleOpen}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>Create Scheduled Trigger</DialogTitle>
            <DialogDescription>
              Enqueue a recurring job into Homestead&apos;s durable invocation queue on a UTC cron schedule.
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-3">
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <Label>Schedule ID (optional)</Label>
                <Input
                  placeholder="daily-digest"
                  value={scheduleId}
                  onChange={(e) => setScheduleId(e.target.value)}
                />
              </div>
              <div className="space-y-1">
                <Label>Cron Expression (UTC)</Label>
                <Input
                  placeholder="0 9 * * * or @daily"
                  value={scheduleCron}
                  onChange={(e) => setScheduleCron(e.target.value)}
                />
              </div>
            </div>
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <Label>Display Name</Label>
                <Input
                  placeholder="Daily Digest"
                  value={scheduleName}
                  onChange={(e) => setScheduleName(e.target.value)}
                />
              </div>
              <div className="space-y-1">
                <Label>Target Kind</Label>
                <Select
                  value={scheduleTargetKind}
                  onValueChange={(v) => setScheduleTargetKind(v as "ai" | "action" | "worker" | "http")}
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="ai">Built-in AI</SelectItem>
                    <SelectItem value="action">Custom Action</SelectItem>
                    <SelectItem value="worker">Pull Worker</SelectItem>
                    <SelectItem value="http">Direct HTTP</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            </div>
            {scheduleTargetKind === "action" ? (
              <div className="space-y-1">
                <Label>Action ID</Label>
                <Input
                  placeholder={actions[0]?.id || "invoices-digest"}
                  value={scheduleActionId}
                  onChange={(e) => setScheduleActionId(e.target.value)}
                />
              </div>
            ) : scheduleTargetKind === "worker" ? (
              <div className="space-y-1">
                <Label>Worker ID</Label>
                <Input
                  placeholder={workers[0]?.id || "digest-worker"}
                  value={scheduleWorkerId}
                  onChange={(e) => setScheduleWorkerId(e.target.value)}
                />
              </div>
            ) : scheduleTargetKind === "http" ? (
              <div className="grid grid-cols-2 gap-3">
                <div className="space-y-1">
                  <Label>HTTP URL</Label>
                  <Input
                    placeholder="https://hooks.example.com/cron"
                    value={scheduleUrl}
                    onChange={(e) => setScheduleUrl(e.target.value)}
                  />
                </div>
                <div className="space-y-1">
                  <Label>HMAC Secret (optional)</Label>
                  <Input
                    type="password"
                    value={scheduleSecret}
                    onChange={(e) => setScheduleSecret(e.target.value)}
                  />
                </div>
              </div>
            ) : (
              <div className="space-y-2 rounded-md border bg-muted/30 p-3">
                <div className="space-y-1">
                  <Label>AI Prompt Template</Label>
                  <Textarea
                    rows={3}
                    placeholder="Draft a short status check for {{schedule.display_name}}"
                    value={scheduleAiPrompt}
                    onChange={(e) => setScheduleAiPrompt(e.target.value)}
                  />
                </div>
                <div className="grid grid-cols-2 gap-3">
                  <div className="space-y-1">
                    <Label>AI Tier</Label>
                    <Select
                      value={scheduleAiTier}
                      onValueChange={(v) => setScheduleAiTier(v as "fast" | "smart" | "vision")}
                    >
                      <SelectTrigger>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="fast">fast</SelectItem>
                        <SelectItem value="smart">smart</SelectItem>
                        <SelectItem value="vision">vision</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                  <div className="space-y-1">
                    <Label>AI Mode</Label>
                    <Select
                      value={scheduleAiMode}
                      onValueChange={(v) =>
                        setScheduleAiMode(v as "output" | "propose" | "record_create")
                      }
                    >
                      <SelectTrigger>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="output">output</SelectItem>
                        <SelectItem value="propose">propose</SelectItem>
                        <SelectItem value="record_create">record_create</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                </div>
                {(scheduleAiMode === "propose" || scheduleAiMode === "record_create") && (
                  <div className="space-y-1">
                    <Label>Target Collection</Label>
                    <Input
                      placeholder={collectionNames[0] || "digests"}
                      value={scheduleAiTargetCol}
                      onChange={(e) => setScheduleAiTargetCol(e.target.value)}
                    />
                  </div>
                )}
              </div>
            )}
            <div className="space-y-1">
              <Label>Static Input JSON</Label>
              <Textarea
                rows={2}
                className="font-mono text-xs"
                value={scheduleInputJson}
                onChange={(e) => setScheduleInputJson(e.target.value)}
              />
            </div>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setScheduleOpen(false)}>
              Cancel
            </Button>
            <Button onClick={handleCreateSchedule} disabled={savingSchedule}>
              {savingSchedule ? "Creating..." : "Create Schedule"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Invoke Action Dialog */}
      <Dialog open={Boolean(invokeTarget)} onOpenChange={(o) => !o && setInvokeTarget(null)}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>Invoke {invokeTarget?.path}</DialogTitle>
            <DialogDescription>
              Run this Custom Action directly with JSON input.
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-3">
            {invokeTarget?.scope === "record" && (
              <div className="space-y-1">
                <Label>Record ID ({invokeTarget.collection})</Label>
                <Input
                  placeholder="iv1"
                  value={invokeRecordId}
                  onChange={(e) => setInvokeRecordId(e.target.value)}
                />
              </div>
            )}
            <div className="space-y-1">
              <Label>Input JSON</Label>
              <Textarea
                rows={4}
                className="font-mono text-xs"
                value={invokeInputJson}
                onChange={(e) => setInvokeInputJson(e.target.value)}
              />
            </div>
            {invokeResult && (
              <pre className="max-h-56 overflow-auto rounded-lg border bg-muted/40 p-3 font-mono text-xs">
                {invokeResult}
              </pre>
            )}
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setInvokeTarget(null)}>
              Close
            </Button>
            <Button onClick={handleInvokeAction} disabled={invoking}>
              {invoking ? "Running..." : "Invoke"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Inspect Invocation Dialog */}
      <Dialog open={Boolean(inspectedInv)} onOpenChange={(o) => !o && setInspectedInv(null)}>
        <DialogContent className="max-w-2xl">
          <DialogHeader>
            <DialogTitle className="font-mono text-base">
              invocations/{inspectedInv?.id}
            </DialogTitle>
            <DialogDescription>
              {inspectedInv?.target_kind}/{inspectedInv?.target_id} · {inspectedInv?.kind} ·{" "}
              {inspectedInv?.status}
            </DialogDescription>
          </DialogHeader>
          <pre className="max-h-96 overflow-auto rounded-lg border bg-muted/40 p-3 font-mono text-xs">
            {inspectedInv ? JSON.stringify(inspectedInv, null, 2) : ""}
          </pre>
          <DialogFooter>
            <Button onClick={() => setInspectedInv(null)}>Close</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

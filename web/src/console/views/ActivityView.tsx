import { useCallback, useEffect, useState } from "react";
import {
  Activity,
  AlertTriangle,
  Bot,
  PauseCircle,
  Radio,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { EmptyState } from "@/components/shared/empty-state";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";

type AgentMode = "active" | "propose_only" | "read_only" | "paused";

interface WriteLimitEntry {
  app_id: string;
  max_writes_per_hour?: number | null;
  max_deletes_per_day?: number | null;
  on_limit: string;
  update_time: string;
}

interface McpSessionEntry {
  session_id: string;
  principal: string;
  subscription_count: number;
  subscriptions: string[];
  idle_seconds: number;
}

const MODE_OPTIONS: { value: AgentMode; label: string; detail: string }[] = [
  { value: "active", label: "Active", detail: "Policies, grants, and per-agent circuit breakers apply normally." },
  { value: "propose_only", label: "Propose Only", detail: "All agent writes require human approval in Review Inbox." },
  { value: "read_only", label: "Read Only", detail: "Agents can read data, but all writes and proposals are denied." },
  { value: "paused", label: "Paused (Kill Switch)", detail: "All agent REST and MCP requests are immediately blocked (503)." },
];

export function ActivityView() {
  const { badges, livePulse, refreshBadges } = useHomestead();
  const [loading, setLoading] = useState(true);
  const [savingMode, setSavingMode] = useState(false);
  const [agentMode, setAgentMode] = useState<AgentMode>("active");
  const [modeUpdateTime, setModeUpdateTime] = useState<string | null>(null);
  const [writeLimits, setWriteLimits] = useState<WriteLimitEntry[]>([]);
  const [sessions, setSessions] = useState<McpSessionEntry[]>([]);
  const [accessLog, setAccessLog] = useState<any[]>([]);
  const [authEvents, setAuthEvents] = useState<any[]>([]);
  const [needsRevisionCount, setNeedsRevisionCount] = useState(0);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const [gRes, sRes, aRes, eRes, revRes] = await Promise.all([
        api<any>("GET", "homestead/agent-guardrails"),
        api<{ results?: McpSessionEntry[] }>("GET", "mcp/sessions"),
        api<{ results?: any[] }>("GET", "access-log?limit=40").catch(() => ({ results: [] })),
        api<{ results?: any[] }>("GET", "auth-events?limit=40").catch(() => ({ results: [] })),
        api<{ results?: any[] }>("GET", "proposals?status=needs_revision&max_page_size=50").catch(() => ({
          results: [],
        })),
      ]);
      setAgentMode((gRes?.agent_mode as AgentMode) || "active");
      setModeUpdateTime(gRes?.update_time || null);
      setWriteLimits(Array.isArray(gRes?.write_limits) ? gRes.write_limits : []);
      setSessions(Array.isArray(sRes?.results) ? sRes.results : []);
      setAccessLog(Array.isArray(aRes?.results) ? aRes.results : []);
      setAuthEvents(Array.isArray(eRes?.results) ? eRes.results : []);
      setNeedsRevisionCount(Array.isArray(revRes?.results) ? revRes.results.length : 0);
    } catch (e: any) {
      toast.error(e?.message || "Failed to load agent activity");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load, livePulse]);

  const handleSetMode = async (mode: AgentMode) => {
    setSavingMode(true);
    try {
      const res = await api<any>("PATCH", "homestead/agent-guardrails", { agent_mode: mode });
      setAgentMode((res?.agent_mode as AgentMode) || mode);
      setModeUpdateTime(res?.update_time || null);
      toast.success(`Global agent mode set to "${mode}"`);
      await Promise.all([load(), refreshBadges()]);
    } catch (e: any) {
      toast.error(e?.message || "Could not update global agent mode");
    } finally {
      setSavingMode(false);
    }
  };

  return (
    <div className="space-y-6">
      <PageHeader
        title="Agent Activity"
        description="Monitor live MCP sessions, audit agent actions, and control global runtime guardrails."
        actions={
          <Button type="button" variant="outline" size="sm" onClick={load} disabled={loading}>
            <RefreshCw className={`mr-1.5 size-3.5 ${loading ? "animate-spin" : ""}`} />
            Refresh
          </Button>
        }
      />

      {agentMode !== "active" && (
        <Alert variant={agentMode === "paused" ? "destructive" : "default"}>
          {agentMode === "paused" ? (
            <PauseCircle className="size-4" />
          ) : (
            <ShieldAlert className="size-4" />
          )}
          <AlertTitle>
            Global Agent Guardrail Active: <span className="font-mono">{agentMode}</span>
          </AlertTitle>
          <AlertDescription>
            {MODE_OPTIONS.find((m) => m.value === agentMode)?.detail}{" "}
            {modeUpdateTime ? `Updated ${when(modeUpdateTime)}.` : ""}
          </AlertDescription>
        </Alert>
      )}

      {/* Global Kill Switch & Summary */}
      <div className="grid gap-4 lg:grid-cols-3">
        <Card className="lg:col-span-2">
          <CardHeader>
            <CardTitle className="flex items-center gap-2">
              {agentMode === "active" ? (
                <ShieldCheck className="size-4 text-primary" />
              ) : (
                <AlertTriangle className="size-4 text-destructive" />
              )}
              Global Agent Guardrails
            </CardTitle>
            <CardDescription>
              Instantly throttle or pause all agent tokens and MCP traffic across Homestead without revoking credentials.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            <div className="grid gap-2 sm:grid-cols-2">
              {MODE_OPTIONS.map((opt) => {
                const selected = agentMode === opt.value;
                return (
                  <button
                    key={opt.value}
                    type="button"
                    disabled={savingMode}
                    onClick={() => handleSetMode(opt.value)}
                    className={`rounded-lg border p-3 text-left transition-colors ${
                      selected
                        ? opt.value === "paused"
                          ? "border-destructive bg-destructive/10"
                          : "border-primary bg-primary/5"
                        : "border-border hover:bg-muted/40"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-sm font-medium">{opt.label}</span>
                      {selected && (
                        <Badge variant={opt.value === "paused" ? "destructive" : "default"} className="text-[10px]">
                          Current
                        </Badge>
                      )}
                    </div>
                    <p className="mt-1 text-xs text-muted-foreground">{opt.detail}</p>
                  </button>
                );
              })}
            </div>
          </CardContent>
        </Card>

        <Card>
          <CardHeader>
            <CardTitle className="flex items-center gap-2">
              <Bot className="size-4" />
              Live Overview
            </CardTitle>
            <CardDescription>Current runtime status</CardDescription>
          </CardHeader>
          <CardContent className="space-y-3 text-sm">
            <div className="flex items-center justify-between">
              <span className="text-muted-foreground">Active MCP sessions</span>
              <Badge variant="secondary" className="font-mono">{sessions.length}</Badge>
            </div>
            <div className="flex items-center justify-between">
              <span className="text-muted-foreground">Pending proposals</span>
              <a href="#/inbox" className="font-mono text-primary hover:underline">
                {badges.proposals || 0}
              </a>
            </div>
            <div className="flex items-center justify-between">
              <span className="text-muted-foreground">Awaiting revision</span>
              <a href="#/inbox" className="font-mono text-primary hover:underline">
                {needsRevisionCount}
              </a>
            </div>
            <div className="flex items-center justify-between">
              <span className="text-muted-foreground">Agents with write limits</span>
              <Badge variant="outline" className="font-mono">{writeLimits.length}</Badge>
            </div>
          </CardContent>
        </Card>
      </div>

      {/* Active MCP Sessions */}
      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-2">
            <Radio className="size-4" />
            Active MCP Sessions ({sessions.length})
          </CardTitle>
          <CardDescription>
            Live MCP Streamable HTTP sessions and active SSE resource subscriptions.
          </CardDescription>
        </CardHeader>
        <CardContent>
          {loading ? (
            <Skeleton className="h-20 w-full" />
          ) : sessions.length === 0 ? (
            <EmptyState
              icon={<Radio className="size-6" />}
              title="No active MCP sessions"
              detail="When an MCP client connects to /mcp, its session and subscribed URIs will appear here."
            />
          ) : (
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Session ID</TableHead>
                  <TableHead>Principal</TableHead>
                  <TableHead>Subscriptions</TableHead>
                  <TableHead className="text-right">Idle</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {sessions.map((s) => (
                  <TableRow key={s.session_id}>
                    <TableCell className="font-mono text-xs">{s.session_id}</TableCell>
                    <TableCell className="font-mono text-xs">{s.principal}</TableCell>
                    <TableCell className="text-xs text-muted-foreground">
                      {s.subscription_count === 0 ? (
                        "None"
                      ) : (
                        <div className="flex flex-wrap gap-1">
                          {s.subscriptions.slice(0, 4).map((uri) => (
                            <Badge key={uri} variant="outline" className="font-mono text-[10px]">
                              {uri}
                            </Badge>
                          ))}
                          {s.subscriptions.length > 4 && (
                            <Badge variant="secondary" className="text-[10px]">
                              +{s.subscriptions.length - 4} more
                            </Badge>
                          )}
                        </div>
                      )}
                    </TableCell>
                    <TableCell className="text-right font-mono text-xs text-muted-foreground">
                      {s.idle_seconds}s
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </CardContent>
      </Card>

      {/* Per-Agent Write-Rate Circuit Breakers */}
      {writeLimits.length > 0 && (
        <Card>
          <CardHeader>
            <CardTitle>Per-Agent Circuit Breakers</CardTitle>
            <CardDescription>
              Configured hourly write and daily delete limits enforced across REST and MCP.
            </CardDescription>
          </CardHeader>
          <CardContent>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Agent</TableHead>
                  <TableHead>Max Writes / Hour</TableHead>
                  <TableHead>Max Deletes / Day</TableHead>
                  <TableHead>On Limit</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {writeLimits.map((wl) => (
                  <TableRow key={wl.app_id}>
                    <TableCell className="font-mono text-xs">apps/{wl.app_id}</TableCell>
                    <TableCell className="font-mono text-xs">
                      {wl.max_writes_per_hour ?? "Unlimited"}
                    </TableCell>
                    <TableCell className="font-mono text-xs">
                      {wl.max_deletes_per_day ?? "Unlimited"}
                    </TableCell>
                    <TableCell>
                      <Badge variant={wl.on_limit === "deny" ? "destructive" : "secondary"}>
                        {wl.on_limit}
                      </Badge>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </CardContent>
        </Card>
      )}

      {/* Recent Audit & Access Activity */}
      <div className="grid gap-4 lg:grid-cols-2">
        <Card>
          <CardHeader>
            <CardTitle className="flex items-center gap-2">
              <Activity className="size-4" />
              Recent Data Access
            </CardTitle>
            <CardDescription>Latest collection reads and writes by apps and agents.</CardDescription>
          </CardHeader>
          <CardContent>
            {loading ? (
              <Skeleton className="h-24 w-full" />
            ) : accessLog.length === 0 ? (
              <p className="text-xs text-muted-foreground">No access log entries yet.</p>
            ) : (
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Actor</TableHead>
                    <TableHead>Collection</TableHead>
                    <TableHead>Op</TableHead>
                    <TableHead className="text-right">Time</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {accessLog.slice(0, 15).map((row, idx) => (
                    <TableRow key={idx}>
                      <TableCell className="font-mono text-xs">{row.actor || row.app || "—"}</TableCell>
                      <TableCell className="font-mono text-xs">{row.collection || "—"}</TableCell>
                      <TableCell>
                        <Badge variant={row.write ? "default" : "outline"} className="text-[10px]">
                          {row.write ? "write" : "read"}
                        </Badge>
                      </TableCell>
                      <TableCell className="text-right text-xs text-muted-foreground">
                        {row.time ? when(row.time) : "—"}
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            )}
          </CardContent>
        </Card>

        <Card>
          <CardHeader>
            <CardTitle>Recent Security &amp; Proposal Events</CardTitle>
            <CardDescription>Audit trail of approvals, revisions, undos, and guardrail changes.</CardDescription>
          </CardHeader>
          <CardContent>
            {loading ? (
              <Skeleton className="h-24 w-full" />
            ) : authEvents.length === 0 ? (
              <p className="text-xs text-muted-foreground">No security events recorded yet.</p>
            ) : (
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Action</TableHead>
                    <TableHead>Actor</TableHead>
                    <TableHead>Target</TableHead>
                    <TableHead className="text-right">Time</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {authEvents.slice(0, 15).map((ev, idx) => (
                    <TableRow key={ev.id || idx}>
                      <TableCell className="font-mono text-xs">{ev.action}</TableCell>
                      <TableCell className="font-mono text-xs text-muted-foreground">{ev.actor}</TableCell>
                      <TableCell className="font-mono text-xs text-muted-foreground">{ev.target || "—"}</TableCell>
                      <TableCell className="text-right text-xs text-muted-foreground">
                        {ev.create_time ? when(ev.create_time) : "—"}
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            )}
          </CardContent>
        </Card>
      </div>
    </div>
  );
}

import { useCallback, useEffect, useState } from "react";
import {
  AlertTriangle,
  Bot,
  Check,
  Edit3,
  ExternalLink,
  Inbox,
  Link2,
  RefreshCw,
  Trash2,
  X,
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
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";

type StatusFilter = "pending" | "approved" | "rejected" | "all";

interface ProposalSummary {
  path: string;
  id: string;
  operation: string;
  status: string;
  title: string;
  reason: string;
  policy_reason: string;
  derived_from: string[];
  changes: any[];
  proposed_by: string;
  acting_person?: string;
  target_owner: string;
  decided_by?: string;
  decision_note?: string;
  edited_by_approver: boolean;
  create_time: string;
  update_time: string;
  expire_time: string;
}

interface ProposalDetail extends ProposalSummary {
  current_snapshots: Record<string, Record<string, any>>;
}

function statusVariant(status: string): "default" | "secondary" | "destructive" | "outline" {
  switch (status) {
    case "pending":
      return "default";
    case "approved":
      return "secondary";
    case "rejected":
    case "expired":
      return "destructive";
    default:
      return "outline";
  }
}

function formatVal(v: unknown): string {
  if (v === undefined) return "—";
  if (v === null) return "null";
  if (typeof v === "string") return v;
  try {
    return JSON.stringify(v);
  } catch {
    return String(v);
  }
}

function ChangePreview({
  change,
  snapshots,
}: {
  change: any;
  snapshots: Record<string, Record<string, any>>;
}) {
  const op = String(change?.op || "");

  if (op === "record_create") {
    const entries = Object.entries(change.body || {});
    return (
      <div className="space-y-1.5 rounded-lg border border-border bg-muted/25 p-3 text-xs">
        <div className="flex flex-wrap items-center gap-2">
          <Badge variant="secondary" className="font-mono text-[11px]">
            create
          </Badge>
          <span className="font-mono font-medium">
            {change.collection}
            {change.id ? `/${change.id}` : ""}
          </span>
        </div>
        <div className="grid gap-1 pt-1">
          {entries.map(([k, v]) => (
            <div key={k} className="flex items-baseline gap-2">
              <span className="min-w-28 font-mono text-muted-foreground">{k}</span>
              <span className="break-all font-mono text-foreground">{formatVal(v)}</span>
            </div>
          ))}
        </div>
      </div>
    );
  }

  if (op === "record_update") {
    const current = snapshots[change.path] || null;
    const patchEntries = Object.entries(change.patch || {});
    const stale = Boolean(change.base_etag && current?.etag && current.etag !== change.base_etag);
    return (
      <div className="space-y-3 rounded-lg border border-border bg-muted/40 p-4 text-sm">
        <div className="flex flex-wrap items-center gap-2">
          <Badge variant="outline" className="font-mono text-[11px]">
            update
          </Badge>
          <a href={`#/r/${change.path}`} className="font-mono font-medium text-primary hover:underline">
            {change.path}
          </a>
          {stale && (
            <Badge variant="destructive" className="gap-1 text-[11px]">
              <AlertTriangle className="size-3" />
              Changed since proposed
            </Badge>
          )}
        </div>
        <div className="space-y-1">
          {patchEntries.map(([k, nextVal]) => (
            <div key={k} className="grid gap-2 rounded-md bg-background p-3 sm:grid-cols-[minmax(6rem,0.5fr)_1fr_1fr]">
              <span className="font-mono font-medium text-foreground">{k}</span>
              <div className="min-w-0"><span className="mb-1 block text-muted-foreground">Current</span><span className="break-all font-mono">{current ? formatVal(current[k]) : "Unavailable"}</span></div>
              <div className="min-w-0"><span className="mb-1 block text-muted-foreground">Proposed</span><span className="break-all font-mono font-semibold text-primary">{formatVal(nextVal)}</span></div>
            </div>
          ))}
        </div>
      </div>
    );
  }

  if (op === "record_delete" || op === "record_undelete") {
    const current = snapshots[change.path] || null;
    return (
      <div className="space-y-1.5 rounded-lg border border-border bg-muted/25 p-3 text-xs">
        <div className="flex flex-wrap items-center gap-2">
          <Badge variant={op === "record_delete" ? "destructive" : "secondary"} className="font-mono text-[11px]">
            {op === "record_delete" ? "delete" : "restore"}
          </Badge>
          <a href={`#/r/${change.path}`} className="font-mono font-medium text-primary hover:underline">
            {change.path}
          </a>
        </div>
        {current && (
          <pre className="max-h-36 overflow-auto rounded bg-background/70 p-2 font-mono text-[11px] text-muted-foreground">
            {JSON.stringify(current, null, 2)}
          </pre>
        )}
      </div>
    );
  }

  if (op === "link_create" || op === "link_delete") {
    return (
      <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border bg-muted/25 p-3 text-xs">
        <Badge variant={op === "link_delete" ? "destructive" : "secondary"} className="font-mono text-[11px]">
          {op === "link_delete" ? "unlink" : "link"}
        </Badge>
        <Link2 className="size-3.5 text-muted-foreground" />
        <span className="font-mono">{change.from_path}</span>
        <span className="text-muted-foreground">—{change.relation}→</span>
        <span className="font-mono">{change.to_path}</span>
      </div>
    );
  }

  if (op === "blob_delete") {
    return (
      <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border bg-muted/25 p-3 text-xs">
        <Badge variant="destructive" className="font-mono text-[11px]">
          blob delete
        </Badge>
        <Trash2 className="size-3.5 text-destructive" />
        <span className="font-mono">{change.path}</span>
      </div>
    );
  }

  return (
    <div className="space-y-1.5 rounded-lg border border-border bg-muted/25 p-3 text-xs">
      <Badge variant="outline" className="font-mono text-[11px]">
        {op || "change"}
      </Badge>
      <pre className="max-h-40 overflow-auto rounded bg-background/70 p-2 font-mono text-[11px]">
        {JSON.stringify(change, null, 2)}
      </pre>
    </div>
  );
}

export function InboxView({ query }: { query?: string }) {
  const requestedId = new URLSearchParams(query || "").get("proposal");
  const { livePulse, refreshBadges, refreshTypes } = useHomestead();
  const [filter, setFilter] = useState<StatusFilter>(requestedId ? "all" : "pending");
  const [proposals, setProposals] = useState<ProposalSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [expandedId, setExpandedId] = useState<string | null>(requestedId);
  const [detailErrors, setDetailErrors] = useState<Record<string, string>>({});
  const [listError, setListError] = useState("");
  const [details, setDetails] = useState<Record<string, ProposalDetail>>({});
  const [notes, setNotes] = useState<Record<string, string>>({});
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editDraft, setEditDraft] = useState("");
  const [busyId, setBusyId] = useState<string | null>(null);
  const [conflictId, setConflictId] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setListError("");
    try {
      const qs = filter === "all" ? "?max_page_size=100" : `?status=${encodeURIComponent(filter)}&max_page_size=100`;
      const res = await api<{ results?: ProposalSummary[] }>("GET", `proposals${qs}`);
      const list = res.results || [];
      if (requestedId && filter === "all" && !list.some((item) => item.id === requestedId)) {
        list.unshift(await api<ProposalDetail>("GET", `proposals/${encodeURIComponent(requestedId)}`));
      }
      setProposals(list);
      setExpandedId((current) => current ?? list[0]?.id ?? null);
    } catch (err: any) {
      setListError(err?.message || "Could not load proposals");
    } finally {
      setLoading(false);
    }
  }, [filter, requestedId]);

  useEffect(() => {
    load();
  }, [load, livePulse]);

  const loadDetail = useCallback(async (id: string) => {
    setDetailErrors((prev) => ({ ...prev, [id]: "" }));
    setDetails((prev) => { const next = { ...prev }; delete next[id]; return next; });
    try {
      const detail = await api<ProposalDetail>("GET", `proposals/${encodeURIComponent(id)}`);
      setDetails((prev) => ({ ...prev, [id]: detail }));
    } catch (err: any) {
      setDetailErrors((prev) => ({ ...prev, [id]: err?.message || "Could not load proposal details" }));
    }
  }, []);

  useEffect(() => {
    if (expandedId) {
      loadDetail(expandedId);
    }
  }, [expandedId, loadDetail]);

  const startEdit = (p: ProposalSummary) => {
    setEditingId(p.id);
    setEditDraft(JSON.stringify(p.changes, null, 2));
  };

  const handleApprove = async (p: ProposalSummary, force = false) => {
    let edits: any[] | undefined;
    if (editingId === p.id) {
      try {
        const parsed = JSON.parse(editDraft);
        if (!Array.isArray(parsed) || parsed.length === 0) {
          toast.error("Edited changes must be a non-empty JSON array");
          return;
        }
        edits = parsed;
      } catch (e: any) {
        toast.error(`Invalid JSON in edits: ${e?.message || e}`);
        return;
      }
    }
    setBusyId(p.id);
    setConflictId(null);
    try {
      await api("POST", `proposals/${encodeURIComponent(p.id)}:approve`, {
        ...(edits ? { edits } : {}),
        ...(notes[p.id]?.trim() ? { note: notes[p.id].trim() } : {}),
        force,
      });
      toast.success(`Approved "${p.title}"`);
      setEditingId(null);
      setExpandedId(null);
      await Promise.all([load(), refreshBadges(), refreshTypes()]);
    } catch (err: any) {
      if (err?.status === 412) {
        setConflictId(p.id);
        await loadDetail(p.id);
        toast.error("Target record changed since proposed. Review the diff or click Force approve.");
      } else {
        toast.error(err?.message || "Could not approve proposal");
      }
    } finally {
      setBusyId(null);
    }
  };

  const handleReject = async (p: ProposalSummary) => {
    setBusyId(p.id);
    try {
      await api("POST", `proposals/${encodeURIComponent(p.id)}:reject`, {
        reason: notes[p.id]?.trim() || "Rejected in Review Inbox",
      });
      toast.success(`Rejected "${p.title}"`);
      setEditingId(null);
      setExpandedId(null);
      await Promise.all([load(), refreshBadges()]);
    } catch (err: any) {
      toast.error(err?.message || "Could not reject proposal");
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div className="space-y-6">
      <PageHeader
        title="Review"
        description="Review changes requested by agents and apps."
        actions={
          <Button type="button" variant="outline" size="sm" onClick={load}>
            <RefreshCw className="mr-1.5 size-3.5" />
            Refresh
          </Button>
        }
      />

      <div className="flex flex-wrap gap-1.5">
        {(["pending", "approved", "rejected", "all"] as StatusFilter[]).map((st) => (
          <Button
            key={st}
            type="button"
            size="sm"
            variant={filter === st ? "default" : "outline"}
            onClick={() => {
              setExpandedId(null);
              setFilter(st);
            }}
          >
            {st.charAt(0).toUpperCase() + st.slice(1)}
          </Button>
        ))}
      </div>

      <p className="text-xs text-muted-foreground">Showing up to 100 recent proposals.</p>
      {listError ? <p role="alert" className="text-sm text-destructive">Could not load proposals: {listError} <button className="underline" onClick={load}>Try again</button></p> : loading ? (
        <div className="space-y-3">
          <Skeleton className="h-28 w-full rounded-xl" />
          <Skeleton className="h-28 w-full rounded-xl" />
        </div>
      ) : proposals.length === 0 ? (
        <EmptyState
          icon={<Inbox className="size-8 text-muted-foreground" />}
          title={filter === "all" ? "No proposals" : `No ${filter} proposals`}
          detail={
            filter === "pending"
              ? "Changes that need your approval will appear here."
              : "Choose another status to see more proposals."
          }
        />
      ) : (
        <div className="grid items-start gap-4 lg:grid-cols-[minmax(15rem,0.8fr)_minmax(0,1.7fr)]">
          <div aria-label="Proposals" className="max-h-64 space-y-2 overflow-y-auto lg:max-h-[calc(100vh-16rem)]">
            {proposals.map((p) => (
              <button key={p.id} type="button" aria-pressed={expandedId === p.id}
                onClick={() => setExpandedId(p.id)}
                className={`w-full rounded-xl border p-4 text-left transition-colors ${expandedId === p.id ? "border-primary bg-accent/50" : "bg-card hover:bg-muted/50"}`}>
                <span className="flex items-start justify-between gap-2"><span className="text-sm font-semibold">{p.title || p.id}</span><Badge variant={statusVariant(p.status)}>{p.status}</Badge></span>
                <span className="mt-2 block break-all text-xs text-muted-foreground">{p.proposed_by}</span>
                <span className="mt-1 block text-xs text-muted-foreground">{p.changes.length} {p.changes.length === 1 ? "change" : "changes"} · {when(p.create_time)}</span>
              </button>
            ))}
          </div>
          {proposals.filter((p) => expandedId === p.id).map((p) => {
            const detail = details[p.id];
            const snapshots = detail?.current_snapshots || {};
            const isPending = p.status === "pending";
            const isEditing = editingId === p.id;
            const busy = busyId === p.id;

            return (
              <Card key={p.id}>
                <CardHeader>
                  <CardTitle className="flex flex-wrap items-center gap-2 text-lg">{p.title || p.id}<Badge variant={statusVariant(p.status)}>{p.status}</Badge></CardTitle>
                  <CardDescription className="flex flex-wrap items-center gap-2"><Bot className="size-3.5" /> {p.proposed_by} · {when(p.create_time)}</CardDescription>
                </CardHeader>
                <CardContent className="space-y-4 border-t border-border pt-4">
                    <p className="text-sm font-medium">Proposed changes</p>
                    {p.policy_reason && (
                      <details className="text-xs text-muted-foreground">
                        <summary className="cursor-pointer font-medium">Why approval is required</summary>
                        <code className="mt-2 block break-all font-mono">{p.policy_reason}</code>
                      </details>
                    )}
                    {p.reason && (
                      <div className="rounded-lg bg-muted/40 p-3 text-sm text-foreground">
                        {p.reason}
                      </div>
                    )}

                    {p.derived_from && p.derived_from.length > 0 && (
                      <div className="flex flex-wrap items-center gap-1.5 text-xs">
                        <span className="text-muted-foreground">Derived from:</span>
                        {p.derived_from.map((src) => {
                          const isBlob = src.startsWith("blobs/");
                          const href = isBlob ? `/v1/${src}:download` : `#/r/${src}`;
                          return (
                            <a
                              key={src}
                              href={href}
                              target={isBlob ? "_blank" : undefined}
                              rel={isBlob ? "noreferrer" : undefined}
                              className="inline-flex items-center gap-1 rounded-md border border-border bg-background px-2 py-0.5 font-mono text-[11px] text-primary hover:underline"
                            >
                              {src}
                              <ExternalLink className="size-3" />
                            </a>
                          );
                        })}
                      </div>
                    )}

                    {!detail && <p role={detailErrors[p.id] ? "alert" : "status"} className="text-sm text-muted-foreground">{detailErrors[p.id] ? `Details unavailable: ${detailErrors[p.id]}` : "Loading current record context…"} {detailErrors[p.id] && <button className="underline" onClick={() => loadDetail(p.id)}>Try again</button>}</p>}
                    <div className="space-y-2">
                      {p.changes.map((ch, idx) => (
                        <ChangePreview key={idx} change={ch} snapshots={snapshots} />
                      ))}
                    </div>

                    {isPending && (
                      <div className="space-y-3 border-t pt-4">
                        <p className="text-xs text-muted-foreground">Your decision applies to the whole proposal.</p>
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <Label htmlFor={`note-${p.id}`} className="text-xs">
                            Reviewer note (optional)
                          </Label>
                          <Button
                            type="button"
                            size="sm"
                            variant="ghost"
                            className="h-7 text-xs"
                            onClick={() => (isEditing ? setEditingId(null) : startEdit(p))}
                          >
                            <Edit3 className="mr-1 size-3.5" />
                            {isEditing ? "Cancel editing" : "Edit changes"}
                          </Button>
                        </div>
                        <Input
                          id={`note-${p.id}`}
                          placeholder="Add a note"
                          value={notes[p.id] || ""}
                          onChange={(e) => setNotes((prev) => ({ ...prev, [p.id]: e.target.value }))}
                          className="h-8 text-xs"
                        />
                        {isEditing && (
                          <div className="space-y-1.5">
                            <Label className="text-xs">Edited changes JSON</Label>
                            <Textarea
                              value={editDraft}
                              onChange={(e) => setEditDraft(e.target.value)}
                              className="min-h-40 font-mono text-xs"
                            />
                          </div>
                        )}
                        <div className="flex flex-wrap items-center gap-2">
                          <Button
                            type="button"
                            size="sm"
                            disabled={busy || !detail}
                            onClick={() => handleApprove(p, false)}
                          >
                            <Check className="mr-1.5 size-3.5" />
                            {isEditing ? "Approve with edits" : "Approve & apply"}
                          </Button>
                          {conflictId === p.id && <p className="w-full text-sm text-destructive">The record changed since this proposal. Review the refreshed values before forcing approval; this may overwrite newer changes.</p>}
                          {conflictId === p.id && (
                            <Button
                              type="button"
                              size="sm"
                              variant="destructive"
                              disabled={busy || !detail}
                              onClick={() => handleApprove(p, true)}
                            >
                              <AlertTriangle className="mr-1.5 size-3.5" />
                              Force approve anyway
                            </Button>
                          )}
                          <Button
                            type="button"
                            size="sm"
                            variant="outline"
                            disabled={busy}
                            onClick={() => handleReject(p)}
                          >
                            <X className="mr-1.5 size-3.5" />
                            Reject
                          </Button>
                          <span className="ml-auto font-mono text-xs text-muted-foreground">
                            {p.operation}
                          </span>
                        </div>
                      </div>
                    )}

                    {!isPending && (
                      <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                        {p.decided_by && <span>Decided by {p.decided_by}</span>}
                        {p.edited_by_approver && <Badge variant="outline">Edited before approve</Badge>}
                        {p.decision_note && <span>· &ldquo;{p.decision_note}&rdquo;</span>}
                        <span className="ml-auto font-mono text-[11px]">{p.operation}</span>
                      </div>
                    )}
                  </CardContent>
              </Card>
            );
          })}
        </div>
      )}
    </div>
  );
}

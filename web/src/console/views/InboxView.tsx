import { useCallback, useEffect, useState } from "react";
import {
  AlertTriangle,
  Bot,
  Check,
  ChevronDown,
  ChevronRight,
  Edit3,
  ExternalLink,
  Inbox,
  Link2,
  MessageSquare,
  RefreshCw,
  RotateCcw,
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

type StatusFilter = "pending" | "needs_revision" | "approved" | "rejected" | "all";

interface ProposalComment {
  id: string;
  proposal_id: string;
  author: string;
  kind: string;
  body: string;
  create_time: string;
}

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
  can_undo?: boolean;
  undone_by?: string;
  undone_time?: string;
  create_time: string;
  update_time: string;
  expire_time: string;
}

interface ProposalDetail extends ProposalSummary {
  current_snapshots: Record<string, Record<string, any>>;
  comments?: ProposalComment[];
}

function statusVariant(status: string): "default" | "secondary" | "destructive" | "outline" {
  switch (status) {
    case "pending":
      return "default";
    case "needs_revision":
      return "outline";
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
              <div className="min-w-0"><span className="mb-1 block text-muted-foreground">Current</span><span className="break-all font-mono">{current ? formatVal(current[k]) : "—"}</span></div>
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

  if (op === "blueprint_apply") {
    const manifestPreview =
      typeof change.manifest === "string"
        ? change.manifest
        : JSON.stringify(change.manifest, null, 2);
    return (
      <div className="space-y-1.5 rounded-lg border border-border bg-muted/25 p-3 text-xs">
        <div className="flex flex-wrap items-center gap-2">
          <Badge variant="secondary" className="font-mono text-[11px]">
            blueprint apply
          </Badge>
          <span className="text-muted-foreground">Declarative homestead.yaml update</span>
        </div>
        <pre className="max-h-60 overflow-auto rounded bg-background/70 p-2 font-mono text-[11px]">
          {manifestPreview}
        </pre>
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

export function InboxView() {
  const { livePulse, refreshBadges, refreshTypes } = useHomestead();
  const [filter, setFilter] = useState<StatusFilter>("pending");
  const [proposals, setProposals] = useState<ProposalSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [details, setDetails] = useState<Record<string, ProposalDetail>>({});
  const [notes, setNotes] = useState<Record<string, string>>({});
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editDraft, setEditDraft] = useState("");
  const [busyId, setBusyId] = useState<string | null>(null);
  const [conflictId, setConflictId] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const qs = filter === "all" ? "" : `?status=${encodeURIComponent(filter)}`;
      const res = await api<{ results?: ProposalSummary[] }>("GET", `proposals${qs}`);
      const list = res.results || [];
      setProposals(list);
      if (list.length > 0 && !expandedId) {
        setExpandedId(list[0].id);
      }
    } catch (err: any) {
      toast.error(err?.message || "Could not load proposals");
    } finally {
      setLoading(false);
    }
  }, [filter, expandedId]);

  useEffect(() => {
    load();
  }, [load, livePulse]);

  const loadDetail = useCallback(async (id: string) => {
    try {
      const detail = await api<ProposalDetail>("GET", `proposals/${encodeURIComponent(id)}`);
      setDetails((prev) => ({ ...prev, [id]: detail }));
    } catch {
      // keep summary view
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

  const handleRequestChanges = async (p: ProposalSummary) => {
    const note = notes[p.id]?.trim();
    if (!note) {
      toast.error("Enter a reviewer note explaining what the agent should revise.");
      return;
    }
    setBusyId(p.id);
    try {
      await api("POST", `proposals/${encodeURIComponent(p.id)}:requestChanges`, { note });
      toast.success(`Requested changes on "${p.title}"`);
      setNotes((prev) => ({ ...prev, [p.id]: "" }));
      await Promise.all([load(), loadDetail(p.id), refreshBadges()]);
    } catch (err: any) {
      toast.error(err?.message || "Could not request changes");
    } finally {
      setBusyId(null);
    }
  };

  const handleUndo = async (p: ProposalSummary) => {
    setBusyId(p.id);
    try {
      const res = await api<any>("POST", `proposals/${encodeURIComponent(p.id)}:undo`, {});
      const u = res?.undo;
      toast.success(
        `Undid "${p.title}" (${u?.restored ?? 0} restored, ${u?.deleted ?? 0} deleted)`,
      );
      await Promise.all([load(), loadDetail(p.id), refreshTypes()]);
    } catch (err: any) {
      toast.error(err?.message || "Could not undo proposal");
    } finally {
      setBusyId(null);
    }
  };

  const filterLabel = (st: StatusFilter) => {
    if (st === "needs_revision") return "Needs Revision";
    return st.charAt(0).toUpperCase() + st.slice(1);
  };

  return (
    <div className="space-y-6">
      <PageHeader
        title="Review Inbox"
        description="Review changes requested by agents and apps."
        actions={
          <Button type="button" variant="outline" size="sm" onClick={load}>
            <RefreshCw className="mr-1.5 size-3.5" />
            Refresh
          </Button>
        }
      />

      <div className="flex flex-wrap gap-1.5">
        {(["pending", "needs_revision", "approved", "rejected", "all"] as StatusFilter[]).map((st) => (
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
            {filterLabel(st)}
          </Button>
        ))}
      </div>

      {loading ? (
        <div className="space-y-3">
          <Skeleton className="h-28 w-full rounded-xl" />
          <Skeleton className="h-28 w-full rounded-xl" />
        </div>
      ) : proposals.length === 0 ? (
        <EmptyState
          icon={<Inbox className="size-8 text-muted-foreground" />}
          title={filter === "all" ? "No proposals" : `No ${filterLabel(filter).toLowerCase()} proposals`}
          detail={
            filter === "pending"
              ? "Changes that need your approval will appear here."
              : "Choose another status to see more proposals."
          }
        />
      ) : (
        <div className="space-y-3">
          {proposals.map((p) => {
            const open = expandedId === p.id;
            const detail = details[p.id];
            const snapshots = detail?.current_snapshots || {};
            const comments = detail?.comments || [];
            const isPending = p.status === "pending";
            const isEditing = editingId === p.id;
            const busy = busyId === p.id;

            return (
              <Card key={p.id}>
                <CardHeader className="pb-3">
                  <div className="flex flex-col gap-2 sm:flex-row sm:items-start sm:justify-between">
                    <button
                      type="button"
                      onClick={() => setExpandedId(open ? null : p.id)}
                      aria-expanded={open}
                      className="flex min-w-0 items-start gap-2 text-left"
                    >
                      {open ? (
                        <ChevronDown className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
                      ) : (
                        <ChevronRight className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
                      )}
                      <div className="min-w-0 space-y-1">
                        <CardTitle className="flex flex-wrap items-center gap-2 text-base">
                          <span>{p.title}</span>
                          <Badge variant={statusVariant(p.status)} className="text-[11px]">
                            {p.status}
                          </Badge>
                          {p.undone_time && (
                            <Badge variant="outline" className="text-[11px]">
                              undone
                            </Badge>
                          )}
                          <Badge variant="outline" className="gap-1 font-mono text-[11px] font-normal">
                            <Bot className="size-3" />
                            {p.proposed_by}
                          </Badge>
                        </CardTitle>
                        <CardDescription className="flex flex-wrap items-center gap-2 text-xs">
                          <span>{p.changes.length} {p.changes.length === 1 ? "change" : "changes"}</span>
                          <span>·</span>
                          <span>Proposed {when(p.create_time)}</span>
                        </CardDescription>
                      </div>
                    </button>
                  </div>
                </CardHeader>

                {open && (
                  <CardContent className="space-y-4 border-t border-border pt-4">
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

                    <div className="space-y-2">
                      {p.changes.map((ch, idx) => (
                        <ChangePreview key={idx} change={ch} snapshots={snapshots} />
                      ))}
                    </div>

                    {comments.length > 0 && (
                      <div className="space-y-2 rounded-lg border border-border bg-muted/20 p-3">
                        <div className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
                          <MessageSquare className="size-3.5" />
                          Review Thread ({comments.length})
                        </div>
                        <div className="space-y-2">
                          {comments.map((c) => (
                            <div key={c.id} className="rounded-md bg-background p-2.5 text-xs">
                              <div className="flex flex-wrap items-center gap-2 text-muted-foreground">
                                <span className="font-mono font-medium text-foreground">{c.author}</span>
                                <Badge variant="outline" className="text-[10px]">
                                  {c.kind}
                                </Badge>
                                <span className="ml-auto">{when(c.create_time)}</span>
                              </div>
                              <p className="mt-1 text-foreground">{c.body}</p>
                            </div>
                          ))}
                        </div>
                      </div>
                    )}

                    {isPending && (
                      <div className="space-y-3 pt-1">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <Label htmlFor={`note-${p.id}`} className="text-xs">
                            Reviewer note (optional for approve/reject, required for Request Changes)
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
                          placeholder="Add a note or revision instructions"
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
                            disabled={busy}
                            onClick={() => handleApprove(p, false)}
                          >
                            <Check className="mr-1.5 size-3.5" />
                            {isEditing ? "Approve with edits" : "Approve & apply"}
                          </Button>
                          {conflictId === p.id && (
                            <Button
                              type="button"
                              size="sm"
                              variant="destructive"
                              disabled={busy}
                              onClick={() => handleApprove(p, true)}
                            >
                              <AlertTriangle className="mr-1.5 size-3.5" />
                              Force approve anyway
                            </Button>
                          )}
                          <Button
                            type="button"
                            size="sm"
                            variant="secondary"
                            disabled={busy}
                            onClick={() => handleRequestChanges(p)}
                          >
                            <MessageSquare className="mr-1.5 size-3.5" />
                            Request Changes
                          </Button>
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
                        {p.undone_time && (
                          <span>
                            · Undone by {p.undone_by} {when(p.undone_time)}
                          </span>
                        )}
                        {p.status === "approved" && p.can_undo && !p.undone_time && (
                          <Button
                            type="button"
                            size="sm"
                            variant="outline"
                            className="h-7 text-xs"
                            disabled={busy}
                            onClick={() => handleUndo(p)}
                          >
                            <RotateCcw className="mr-1.5 size-3" />
                            Undo changes
                          </Button>
                        )}
                        <span className="ml-auto font-mono text-[11px]">{p.operation}</span>
                      </div>
                    )}
                  </CardContent>
                )}
              </Card>
            );
          })}
        </div>
      )}
    </div>
  );
}

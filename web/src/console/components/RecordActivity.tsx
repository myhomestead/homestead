import { useState, type FormEvent } from "react";
import { api } from "@/lib/api";
import { when } from "@/lib/format";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

type TrailEvent = { key: string; time: string; kind: string; label: string; actor?: string; href?: string; detail?: string };
type Trail = { path: string; events: TrailEvent[]; errors: string[] };

export function RecordActivity({ initialPath = "" }: { initialPath?: string }) {
  const [path, setPath] = useState(initialPath);
  const [trail, setTrail] = useState<Trail | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const load = async (event: FormEvent) => {
    event.preventDefault();
    const match = path.trim().match(/^([a-z_-]+)\/([a-z0-9-]+)$/);
    if (!match) { setError("Enter a record path such as expenses/exp-123."); return; }
    const [, collection, id] = match;
    const recordPath = `${collection}/${id}`;
    setBusy(true); setError(""); setTrail(null);
    try {
      const readPages = async (kind: string) => {
        const results: any[] = [];
        let cursor: { before_time: string; before_id: string } | null = null;
        do {
          const params = new URLSearchParams({ kind, max_page_size: "200" });
          if (cursor) { params.set("before_time", cursor.before_time); params.set("before_id", cursor.before_id); }
          const page: { results?: any[]; next_page?: { before_time: string; before_id: string } | null } = await api("GET", `homestead/activity/${collection}/${id}?${params}`);
          results.push(...(page.results || []));
          cursor = page.next_page || null;
        } while (cursor);
        return { results };
      };
      const sources = await Promise.allSettled([
        api<{ results?: any[] }>("GET", `${recordPath}/revisions`),
        readPages("proposals"),
        readPages("invocations"),
      ]);
      const errors: string[] = [];
      const read = (index: number, label: string) => {
        const source = sources[index];
        if (source.status === "rejected") { errors.push(`${label}: ${source.reason?.message || "unavailable"}`); return []; }
        return source.value.results || [];
      };
      const revisions = read(0, "Revisions");
      const proposals = read(1, "Proposals");
      const invocations = read(2, "Invocations");
      const events: TrailEvent[] = [];
      for (const revision of revisions) events.push({ key: `revision:${revision.revision_id}`, time: revision.create_time, kind: "Revision", label: revision.op || "Record changed", actor: revision.actor, href: `#/r/${recordPath}`, detail: revision.revision_id });
      for (const proposal of proposals) {
        events.push({ key: `proposal:${proposal.id}`, time: proposal.create_time, kind: "Proposal", label: proposal.title || proposal.id, actor: proposal.proposed_by, href: `#/review?proposal=${encodeURIComponent(proposal.id)}`, detail: proposal.operation });
        if (proposal.decided_by) events.push({ key: `decision:${proposal.id}`, time: proposal.update_time, kind: "Decision", label: proposal.status, actor: proposal.decided_by, href: `#/review?proposal=${encodeURIComponent(proposal.id)}`, detail: proposal.decision_note });
      }
      const operationPaths = new Set(proposals.map((proposal: any) => proposal.operation).filter(Boolean));
      for (const invocation of invocations) {
        const operationPath = invocation.operation_id ? `operations/${String(invocation.operation_id).replace(/^operations\//, "")}` : "";
        events.push({ key: `invocation:${invocation.id}`, time: invocation.create_time, kind: "Invocation", label: `${invocation.target_kind}/${invocation.target_id} · ${invocation.status}`, actor: invocation.actor_path, href: "#/build?tab=invocations", detail: operationPaths.has(operationPath) ? `Shares ${operationPath} with a proposal` : operationPath || undefined });
      }
      events.sort((a, b) => (b.time || "").localeCompare(a.time || "") || a.key.localeCompare(b.key));
      setTrail({ path: recordPath, events, errors });
    } finally { setBusy(false); }
  };
  return <Card><CardHeader><CardTitle className="text-base">Record activity</CardTitle></CardHeader><CardContent className="space-y-4">
    <form onSubmit={load} className="flex flex-wrap items-end gap-2"><div className="min-w-48 flex-1 space-y-1"><Label htmlFor="activity-record">Record path</Label><Input id="activity-record" value={path} onChange={(event) => setPath(event.target.value)} placeholder="expenses/exp-123" /></div><Button disabled={busy}>{busy ? "Loading…" : "Show activity"}</Button></form>
    <p className="text-xs text-muted-foreground">Revisions and proposals or invocations that explicitly name this record. Events sharing a record are not necessarily causally related; older entries without a recorded identifier cannot be linked.</p>
    {error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
    {trail && <><h3 className="text-sm font-semibold">{trail.path}</h3>{trail.errors.length > 0 && <Alert variant="destructive"><AlertDescription>Some sources are unavailable: {trail.errors.join("; ")}</AlertDescription></Alert>}{trail.events.length ? <div className="divide-y">{trail.events.map((item) => <div key={item.key} className="flex flex-wrap items-start gap-3 py-3"><Badge variant="outline">{item.kind}</Badge><div className="min-w-0 flex-1"><a href={item.href} className="text-sm font-medium text-primary hover:underline">{item.label}</a><p className="break-all text-xs text-muted-foreground">{item.actor}{item.detail ? ` · ${item.detail}` : ""}</p></div><span className="text-xs text-muted-foreground">{when(item.time)}</span></div>)}</div> : <p className="text-sm text-muted-foreground">No matching events in the available sources.</p>}</>}
  </CardContent></Card>;
}

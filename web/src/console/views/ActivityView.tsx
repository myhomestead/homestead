import { useEffect, useState } from "react";
import { api } from "@/lib/api";
import { when } from "@/lib/format";
import { RecordActivity } from "../components/RecordActivity";
import { PageHeader } from "@/components/shared/page-header";
import { Card, CardContent } from "@/components/ui/card";
import { Badge } from "@/components/ui/badge";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Skeleton } from "@/components/ui/skeleton";

type Result = { items?: any[]; error?: string };
function Source({ result, children }: { result: Result | null; children: (items: any[]) => React.ReactNode }) {
  if (!result) return <Skeleton className="h-24 w-full" />;
  if (result.error) return <p role="alert" className="text-sm text-destructive">Unable to load activity: {result.error}</p>;
  if (!result.items?.length) return <p className="text-sm text-muted-foreground">No activity in this source.</p>;
  return <>{children(result.items)}</>;
}
export function ActivityView({ query }: { query?: string }) {
  const record = new URLSearchParams(query || "").get("record") || "";
  const [proposals, setProposals] = useState<Result | null>(null);
  const [invocations, setInvocations] = useState<Result | null>(null);
  const [security, setSecurity] = useState<Result | null>(null);
  useEffect(() => {
    let active = true;
    const load = (path: string, set: (result: Result) => void) => {
      api<{ results?: any[] }>("GET", path).then((r) => { if (active) set({ items: r.results || [] }); })
        .catch((e) => { if (active) set({ error: e?.message || "Request failed" }); });
    };
    load("proposals?max_page_size=100", setProposals);
    load("invocations?limit=100", setInvocations);
    load("auth-events?max_page_size=100", setSecurity);
    return () => { active = false; };
  }, []);
  return <div className="space-y-6"><PageHeader title="Activity" description="Inspect proposals, invocations, and security events." />
    <Tabs defaultValue={record ? "record" : "proposals"} className="space-y-4"><TabsList><TabsTrigger value="record">Record trail</TabsTrigger><TabsTrigger value="proposals">Proposals</TabsTrigger><TabsTrigger value="invocations">Invocations</TabsTrigger><TabsTrigger value="security">Security</TabsTrigger></TabsList>
      <p className="text-xs text-muted-foreground">The Proposals, Invocations, and Security tabs each show up to 100 recent items. They do not represent all server activity.</p>
      <TabsContent value="record"><RecordActivity initialPath={record} /></TabsContent>
      <TabsContent value="proposals"><Card><CardContent className="p-5"><Source result={proposals}>{(items) => <div className="divide-y">{items.map((p) => <a key={p.id} href={`#/review?proposal=${encodeURIComponent(p.id)}`} className="flex flex-wrap items-center gap-3 py-3 hover:text-primary"><div className="min-w-0 flex-1"><p className="text-sm font-medium">{p.title || p.id}</p><p className="text-xs text-muted-foreground">{p.proposed_by} · {when(p.create_time)}</p></div><Badge variant="outline">{p.status}</Badge></a>)}</div>}</Source><a href="#/review" className="mt-4 inline-block text-sm text-primary hover:underline">Open review →</a></CardContent></Card></TabsContent>
      <TabsContent value="invocations"><Card><CardContent className="p-5"><Source result={invocations}>{(items) => <div className="divide-y">{items.map((i) => <div key={i.id} className="flex flex-wrap items-center gap-3 py-3"><div className="min-w-0 flex-1"><p className="break-all text-sm font-medium">{i.target_kind}/{i.target_id}</p><p className="text-xs text-muted-foreground">{i.kind} · {when(i.create_time)}</p></div><Badge variant="outline">{i.status}</Badge></div>)}</div>}</Source><a href="#/build?tab=invocations" className="mt-4 inline-block text-sm text-primary hover:underline">Inspect and replay invocations →</a></CardContent></Card></TabsContent>
      <TabsContent value="security"><Card><CardContent className="p-5"><Source result={security}>{(items) => <div className="divide-y">{items.map((event, index) => <div key={index} className="flex flex-wrap items-center gap-3 py-3"><div className="min-w-0 flex-1"><p className="text-sm font-medium">{event.action}</p><p className="text-xs text-muted-foreground">{event.actor}{event.target ? ` → ${event.target}` : ""}</p></div><span className="text-xs text-muted-foreground">{when(event.time)}</span></div>)}</div>}</Source></CardContent></Card></TabsContent>
    </Tabs></div>;
}

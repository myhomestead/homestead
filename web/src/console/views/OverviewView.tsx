import { useEffect, useState } from "react";
import { ArrowRight, Bot, Database, Inbox } from "lucide-react";
import { api } from "@/lib/api";
import { title, when } from "@/lib/format";
import { PageHeader } from "@/components/shared/page-header";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { useHomestead } from "../context/HomesteadContext";

type Result<T> = { data?: T; error?: string };
interface Proposal { id: string; title: string; proposed_by: string; create_time: string; changes: unknown[] }
interface Connection { id: string; client_name?: string; display_name?: string }
interface Collection { name: string; description?: string }

function Section<T>({ result, empty, children }: { result: Result<T[]> | null; empty: string; children: (items: T[]) => React.ReactNode }) {
  if (!result) return <Skeleton className="h-20 w-full" />;
  if (result.error) return <p role="alert" className="text-sm text-destructive">Unable to load: {result.error}</p>;
  if (!result.data?.length) return <p className="text-sm text-muted-foreground">{empty}</p>;
  return <>{children(result.data)}</>;
}

export function OverviewView() {
  const { homestead, livePulse } = useHomestead();
  const [reviews, setReviews] = useState<Result<Proposal[]> | null>(null);
  const [collections, setCollections] = useState<Result<Collection[]> | null>(null);
  const [connections, setConnections] = useState<Result<Connection[]> | null>(null);
  useEffect(() => {
    let active = true;
    const load = <T,>(path: string, set: (value: Result<T[]>) => void) => {
      api<{ results?: T[] }>("GET", path).then((res) => { if (active) set({ data: res.results || [] }); })
        .catch((error) => { if (active) set({ error: error?.message || "Request failed" }); });
    };
    load<Proposal>("proposals?status=pending&max_page_size=5", setReviews);
    load<Collection>("types", setCollections);
    load<Connection>("agent-connections", setConnections);
    return () => { active = false; };
  }, [livePulse]);
  return (
    <div className="space-y-8">
      <PageHeader title="Overview" description={`Your ${homestead?.display_name || "Homestead"}, at a glance.`} />
      <section className="space-y-3" aria-labelledby="attention-title">
        <div className="flex items-center justify-between"><h2 id="attention-title" className="text-lg font-semibold">Needs your attention</h2><a href="#/review" className="text-sm font-medium text-primary hover:underline">All reviews →</a></div>
        <Card><CardContent className="p-5"><Section result={reviews} empty="No pending reviews.">{(items) => <div className="divide-y">{items.map((p) => <a key={p.id} href={`#/review?proposal=${encodeURIComponent(p.id)}`} className="flex items-center gap-3 py-3 first:pt-0 last:pb-0"><span className="rounded-lg bg-accent p-2 text-primary"><Inbox className="size-4" /></span><span className="min-w-0 flex-1"><span className="block truncate text-sm font-medium">{p.title || p.id}</span><span className="block text-xs text-muted-foreground">{p.proposed_by} · {p.changes?.length || 0} changes · {when(p.create_time)}</span></span><ArrowRight className="size-4 text-muted-foreground" /></a>)}</div>}</Section></CardContent></Card>
        {reviews?.data && reviews.data.length >= 5 && <p className="text-xs text-muted-foreground">Showing up to five pending proposals.</p>}
      </section>
      <div className="grid gap-5 md:grid-cols-2">
        <Card><CardHeader className="flex flex-row items-center justify-between"><CardTitle className="flex items-center gap-2 text-base"><Database className="size-4 text-primary" /> Collections</CardTitle><a href="#/data" className="text-sm text-primary hover:underline">View data →</a></CardHeader><CardContent><Section result={collections} empty="Create a collection to start storing data.">{(items) => <div className="divide-y">{items.slice(0, 5).map((c) => <a key={c.name} href={`#/c/${c.name}`} className="block py-2 text-sm font-medium hover:text-primary">{title(c.name)} <span className="ml-2 font-normal text-muted-foreground">{c.description}</span></a>)}</div>}</Section></CardContent></Card>
        <Card><CardHeader className="flex flex-row items-center justify-between"><CardTitle className="flex items-center gap-2 text-base"><Bot className="size-4 text-primary" /> Agents</CardTitle><a href="#/agents" className="text-sm text-primary hover:underline">Manage →</a></CardHeader><CardContent><Section result={connections} empty="Connect an agent to get started.">{(items) => <><p className="text-sm">{items.length} authorized {items.length === 1 ? "connection" : "connections"}</p><p className="mt-2 text-xs text-muted-foreground">Authorization does not indicate an active session.</p></>}</Section></CardContent></Card>
      </div>
      <div className="rounded-xl border bg-muted/30 p-5"><h2 className="font-semibold">Build with Homestead</h2><p className="mt-1 text-sm text-muted-foreground">Create collections, connect agents, and choose what they can access.</p><div className="mt-3 flex flex-wrap gap-4 text-sm font-medium text-primary"><a href="#/data" className="hover:underline">Explore data →</a><a href="#/agents" className="hover:underline">Connect an agent →</a><a href="#/access" className="hover:underline">Set access →</a></div></div>
    </div>
  );
}

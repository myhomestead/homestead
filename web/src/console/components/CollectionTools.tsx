import { useEffect, useState } from "react";
import { api } from "@/lib/api";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";

export function CollectionTools({ name, type, section, onEdit }: { name: string; type: any; section: string; onEdit: () => void }) {
  const [grants, setGrants] = useState<any[] | null>(null);
  const [paths, setPaths] = useState<string[] | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    setError("");
    if (section === "access") {
      setGrants(null);
      api<{ results?: any[] }>("GET", "grants").then((r) => {
        if (active) setGrants((r.results || []).filter((g) => g.resource === name || g.resource === `${name}/*` || g.resource?.startsWith(`${name}/`)));
      }).catch((e) => { if (active) setError(e.message); });
    }
    if (section === "api") {
      setPaths(null);
      api<{ paths?: Record<string, unknown> }>("GET", "openapi.json").then((r) => {
        if (active) setPaths(Object.keys(r.paths || {}).filter((p) => p === `/v1/${name}` || p.startsWith(`/v1/${name}/`) || p.startsWith(`/v1/${name}:`)).sort());
      }).catch((e) => { if (active) setError(e.message); });
    }
    return () => { active = false; };
  }, [name, section]);
  if (section === "fields") {
    const fields = Array.isArray(type?.fields) ? type.fields : Object.entries(type?.fields || {}).map(([fieldName, value]) => ({ name: fieldName, ...(value as object) }));
    return <Card><CardHeader className="flex flex-row items-center justify-between"><CardTitle className="text-base">Fields</CardTitle>{name !== "users" && type && <Button variant="outline" size="sm" onClick={onEdit}>Edit schema</Button>}</CardHeader><CardContent>{fields.length ? <div className="divide-y">{fields.map((f: any) => <div className="flex flex-wrap items-center gap-3 py-3" key={f.name}><span className="font-mono text-sm">{f.name}</span><Badge variant="secondary">{f.kind || f.type || "field"}</Badge>{f.required && <span className="text-xs text-muted-foreground">Required</span>}</div>)}</div> : <p className="text-sm text-muted-foreground">No fields in this schema.</p>}</CardContent></Card>;
  }
  if (section === "access") return <Card><CardHeader><CardTitle className="text-base">Collection access</CardTitle></CardHeader><CardContent className="space-y-4"><p className="text-sm text-muted-foreground">Grants are one part of access. Scopes, policies, field rules, and hooks also apply.</p>{error ? <p role="alert" className="text-sm text-destructive">Could not load grants: {error}</p> : grants === null ? <p className="text-sm text-muted-foreground">Loading grants…</p> : grants.length ? <div className="divide-y">{grants.map((g) => <div key={g.id} className="flex flex-wrap gap-2 py-3 text-sm"><span className="font-mono">{g.subject}</span><Badge variant="outline">{g.effect}</Badge><span>{(g.verbs || []).join(", ")}</span><span className="text-muted-foreground">{g.resource}</span></div>)}</div> : <p className="text-sm text-muted-foreground">No grants specifically target this collection. Broader grants and policies may still apply.</p>}<div className="flex flex-wrap gap-4 text-sm text-primary"><a className="hover:underline" href="#/access">Manage grants →</a><a className="hover:underline" href={`#/access?tab=simulator&resource=${encodeURIComponent(name)}`}>Test a request →</a></div>{name !== "users" && <Button size="sm" variant="outline" onClick={onEdit}>Edit collection and field policies</Button>}</CardContent></Card>;
  return <Card><CardHeader><CardTitle className="text-base">API &amp; MCP</CardTitle></CardHeader><CardContent className="space-y-4"><p className="text-sm text-muted-foreground">Paths from this Homestead’s live OpenAPI document.</p>{error ? <p role="alert" className="text-sm text-destructive">Could not load OpenAPI: {error}</p> : paths === null ? <p className="text-sm text-muted-foreground">Loading API paths…</p> : paths.length ? <div className="space-y-2">{paths.map((path) => <code key={path} className="block break-all rounded-md border bg-muted/30 p-2 text-xs">{path}</code>)}</div> : <p className="text-sm text-muted-foreground">No paths found for this collection.</p>}<div className="flex gap-4 text-sm text-primary"><a href="/v1/openapi.json" target="_blank" rel="noreferrer" className="hover:underline">OpenAPI document ↗</a><a href="#/agents" className="hover:underline">Connect an agent →</a></div></CardContent></Card>;
}

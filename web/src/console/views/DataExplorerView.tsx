import { useEffect, useMemo, useState } from "react";
import { Bot, Code2, Database, Download, FileJson, GitBranch, Layers, Plus, Search } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { collectionIcon, title, words } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { CollectionSchemaDialog } from "../components/CollectionSchemaDialog";
import { PageHeader } from "@/components/shared/page-header";
import { EmptyState } from "@/components/shared/empty-state";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

export function DataExplorerView() {
  const { types, capabilities, refreshTypes } = useHomestead();
  const [mesh, setMesh] = useState<any>(null);
  const [counts, setCounts] = useState<Record<string, number>>({});
  const [loading, setLoading] = useState(true);
  const [exporting, setExporting] = useState(false);
  const [query, setQuery] = useState("");
  const [createOpen, setCreateOpen] = useState(false);

  useEffect(() => {
    let active = true;
    Promise.all([
      refreshTypes(),
      api<{ collections?: Record<string, number> }>("GET", "homestead/stats").catch(() => null),
      api<any>("GET", "homestead/mesh").catch(() => null),
    ]).then(([, stats, meshRes]) => {
      if (!active) return;
      setCounts(stats?.collections || {});
      setMesh(meshRes);
      setLoading(false);
    });
    return () => {
      active = false;
    };
  }, [refreshTypes]);

  const ordered = useMemo(() => {
    return [...types].sort((a, b) => {
      if (a.name === "people" && b.name !== "people") return 1;
      if (b.name === "people" && a.name !== "people") return -1;
      return a.name.localeCompare(b.name);
    });
  }, [types]);

  const totalRecords = useMemo(
    () => ordered.reduce((sum, t) => sum + (Number(counts[t.name]) || 0), 0),
    [ordered, counts],
  );

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return ordered;
    return ordered.filter((t) => {
      const fieldNames = Array.isArray(t.fields)
        ? t.fields.map((f: any) => f?.name || "").join(" ")
        : Object.keys(t.fields || {}).join(" ");
      const haystack = `${t.name} ${title(t.name)} ${t.description || ""} ${fieldNames}`.toLowerCase();
      return haystack.includes(q);
    });
  }, [ordered, query]);

  const exportJson = async () => {
    setExporting(true);
    try {
      const dump: Record<string, unknown> = {
        exported_at: new Date().toISOString(),
        collections: {},
      };
      const out: Record<string, unknown[]> = {};
      for (const t of ordered) {
        const res = await api<{ results?: unknown[] }>(
          "GET",
          `${encodeURIComponent(t.name)}?max_page_size=1000`,
        ).catch(() => ({ results: [] }));
        out[t.name] = res.results || [];
      }
      dump.collections = out;
      const blob = new Blob([JSON.stringify(dump, null, 2)], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `homestead-export-${new Date().toISOString().slice(0, 10)}.json`;
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 3000);
      toast.success("Exported household data as JSON");
    } catch (err: any) {
      toast.error(err?.message || "Export failed");
    } finally {
      setExporting(false);
    }
  };

  const downloadOpenApi = async () => {
    try {
      const spec = await api<Record<string, unknown>>("GET", "openapi.json");
      const blob = new Blob([JSON.stringify(spec, null, 2)], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = "openapi.json";
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 3000);
      toast.success("Downloaded AEP OpenAPI 3.1 spec");
    } catch (err: any) {
      toast.error(err?.message || "Could not download OpenAPI spec");
    }
  };

  const downloadTypes = async () => {
    try {
      const res = await fetch("/v1/types:typescript", {
        credentials: "same-origin",
        headers: { "X-Homestead-Request": "1" },
      });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const text = await res.text();
      const blob = new Blob([text], { type: "text/plain;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = "homestead.d.ts";
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 3000);
      toast.success("Downloaded TypeScript SDK definitions");
    } catch (err: any) {
      toast.error(err?.message || "Could not download TypeScript definitions");
    }
  };

  const meshCollections: any[] = mesh?.collections || [];
  const meshApps: any[] = mesh?.apps || [];

  return (
    <div className="space-y-6">
      <PageHeader
        title="Data"
        description={
          loading
            ? "Loading your vault…"
            : `${ordered.length} ${ordered.length === 1 ? "collection" : "collections"} · ${totalRecords} ${totalRecords === 1 ? "record" : "records"} · owned privately on your computer`
        }
        actions={
          <div className="flex flex-wrap items-center gap-2">
            <Button type="button" size="sm" onClick={() => setCreateOpen(true)}>
              <Plus className="mr-1.5 size-3.5" />
              New Collection
            </Button>
            <Button type="button" variant="outline" size="sm" onClick={downloadOpenApi}>
              <FileJson className="mr-1.5 size-3.5" />
              OpenAPI
            </Button>
            <Button type="button" variant="outline" size="sm" onClick={downloadTypes}>
              <Code2 className="mr-1.5 size-3.5" />
              TS Types
            </Button>
            <Button type="button" variant="outline" size="sm" disabled={exporting} onClick={exportJson}>
              <Download className="mr-1.5 size-3.5" />
              {exporting ? "Exporting…" : "Export JSON"}
            </Button>
          </div>
        }
      />

      <CollectionSchemaDialog
        open={createOpen}
        onOpenChange={setCreateOpen}
        onSaved={async () => {
          await refreshTypes();
        }}
      />

      <Tabs defaultValue="collections" className="space-y-4">
        <TabsList>
          <TabsTrigger value="collections" className="gap-1.5">
            <Database className="size-3.5" />
            Collections ({ordered.length})
          </TabsTrigger>
          {capabilities.features.apps && (
            <TabsTrigger value="mesh" className="gap-1.5">
              <GitBranch className="size-3.5" />
              Apps &amp; Access
            </TabsTrigger>
          )}
        </TabsList>

        <TabsContent value="mesh" className="space-y-4">
          {loading ? (
            <div className="grid gap-3.5 sm:grid-cols-2">
              <Skeleton className="h-36 rounded-xl" />
              <Skeleton className="h-36 rounded-xl" />
            </div>
          ) : meshCollections.length === 0 ? (
            <EmptyState
              icon={<GitBranch className="size-8 text-muted-foreground" />}
              title="No meshed collections yet"
              detail="Install starter apps (like Documents, Receipts, Recipes, or Grocery List) to see how your apps and AI assistants share household data."
              action={
                <Button asChild>
                  <a href="#/apps">Browse apps</a>
                </Button>
              }
            />
          ) : (
            <>
              <div className="grid gap-3.5 sm:grid-cols-2">
                {meshCollections.map((c) => (
                  <Card key={c.name} className="overflow-hidden">
                    <CardHeader className="pb-2.5">
                      <div className="flex items-start justify-between gap-2">
                        <a
                          href={`#/c/${c.name}`}
                          className="flex items-center gap-2 font-semibold text-foreground hover:text-primary"
                        >
                          <span>{collectionIcon(c.name)}</span>
                          <span>{title(c.name)}</span>
                        </a>
                        <div className="flex items-center gap-1.5">
                          <Badge variant="secondary" className="text-[11px] font-normal">
                            {c.record_count} {c.record_count === 1 ? "item" : "items"}
                          </Badge>
                        </div>
                      </div>
                      {c.description && (
                        <p className="text-xs text-muted-foreground">{c.description}</p>
                      )}
                    </CardHeader>
                    <CardContent className="space-y-2.5 pt-0 text-xs">
                      <div className="space-y-1">
                        <div className="flex items-center gap-1 text-[11px] font-medium uppercase tracking-wide text-muted-foreground">
                          <Layers className="size-3" />
                          Apps using this collection
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          {c.apps?.length ? (
                            c.apps.map((a: any) => (
                              <a key={a.app_id} href={`#/apps/${a.app_id}`}>
                                <Badge variant="secondary" className="text-[11px] font-normal hover:bg-accent">
                                  {a.display_name} ({a.modes.join(", ") || "bound"})
                                </Badge>
                              </a>
                            ))
                          ) : (
                            <span className="text-muted-foreground">Built-in / admin only</span>
                          )}
                        </div>
                      </div>

                      <div className="space-y-1">
                        <div className="flex items-center gap-1 text-[11px] font-medium uppercase tracking-wide text-muted-foreground">
                          <Bot className="size-3" />
                          Connected AI assistants
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          {c.agents?.length ? (
                            c.agents.map((ag: any) => (
                              <a key={ag.id} href="#/ai">
                                <Badge
                                  variant={ag.level === "write" ? "default" : "outline"}
                                  className="text-[11px] font-normal"
                                >
                                  {ag.client_name}: {ag.level}
                                </Badge>
                              </a>
                            ))
                          ) : (
                            <span className="text-muted-foreground">No AI access granted</span>
                          )}
                        </div>
                      </div>
                    </CardContent>
                  </Card>
                ))}
              </div>

              {meshApps.some((a) => a.triggers?.length > 0) && (
                <Card>
                  <CardHeader className="pb-2">
                    <CardTitle className="text-sm">Active Triggers</CardTitle>
                  </CardHeader>
                  <CardContent className="space-y-2 text-xs">
                    {meshApps.map((a) => (
                      <div key={a.id} className="space-y-1">
                        {a.triggers?.map((tr: any, idx: number) => (
                          <div key={`${a.id}-tr-${idx}`} className="flex items-center gap-2 text-foreground">
                            <GitBranch className="size-3.5 text-primary" />
                            <span>
                              On <code>{tr.collection}</code> ({tr.on.join("/")}) →{" "}
                              <strong>{a.display_name}</strong>.<code>{tr.handler}</code>
                            </span>
                          </div>
                        ))}
                      </div>
                    ))}
                  </CardContent>
                </Card>
              )}
            </>
          )}
        </TabsContent>

        <TabsContent value="collections" className="space-y-4">
          {ordered.length > 5 && (
            <div className="relative max-w-sm">
              <Search className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground" />
              <Input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Filter collections…"
                className="pl-9"
              />
            </div>
          )}

          {loading ? (
            <div className="grid gap-3.5 sm:grid-cols-2 lg:grid-cols-3">
              <Skeleton className="h-28 rounded-xl" />
              <Skeleton className="h-28 rounded-xl" />
              <Skeleton className="h-28 rounded-xl" />
            </div>
          ) : visible.length === 0 ? (
            <EmptyState
              icon={<Database className="size-8 text-muted-foreground" />}
              title={query.trim() ? "No matching collections" : "No collections yet"}
              detail={
                query.trim()
                  ? "Try a different search term or clear the filter."
                  : "Install an app from the catalog to start keeping household data here."
              }
              action={
                query.trim() ? (
                  <Button variant="outline" onClick={() => setQuery("")}>
                    Clear filter
                  </Button>
                ) : (
                  <Button asChild>
                    <a href="#/apps">Browse apps</a>
                  </Button>
                )
              }
            />
          ) : (
            <div className="grid gap-3.5 sm:grid-cols-2 lg:grid-cols-3">
              {visible.map((t) => {
                const count = counts[t.name] ?? 0;
                const fieldList = Array.isArray(t.fields)
                  ? t.fields.map((f: any) => f?.name).filter(Boolean)
                  : Object.keys(t.fields || {});
                const preview = fieldList.slice(0, 4).map((f: string) => words(f)).join(", ");
                const extra = fieldList.length > 4 ? ` +${fieldList.length - 4}` : "";
                const subtitle = t.description || (preview ? `Fields: ${preview}${extra}` : "");
                return (
                  <a key={t.name} href={`#/c/${t.name}`} className="group block">
                    <Card className="h-full transition-all group-hover:-translate-y-0.5 group-hover:border-primary/50 group-hover:shadow-md">
                      <CardContent className="flex h-full flex-col justify-between gap-3 py-4">
                        <div className="flex items-start justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-2 font-semibold text-foreground">
                            <span aria-hidden="true" className="text-base">
                              {collectionIcon(t.name)}
                            </span>
                            <span className="truncate">{title(t.name)}</span>
                          </div>
                          <Badge variant="secondary" className="shrink-0 font-normal">
                            {count} {count === 1 ? "item" : "items"}
                          </Badge>
                        </div>
                        {subtitle && (
                          <p className="line-clamp-2 text-xs leading-relaxed text-muted-foreground">
                            {subtitle}
                          </p>
                        )}
                      </CardContent>
                    </Card>
                  </a>
                );
              })}
            </div>
          )}
        </TabsContent>
      </Tabs>
    </div>
  );
}

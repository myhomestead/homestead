import { useEffect, useMemo, useState } from "react";
import { Code2, CornerDownRight, Database, Download, FileJson, Plus, Search } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import {
  collectionDepth,
  collectionIcon,
  collectionLeafSegment,
  title,
  wildcardListPath,
  words,
} from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { CollectionSchemaDialog } from "../components/CollectionSchemaDialog";
import { PageHeader } from "@/components/shared/page-header";
import { EmptyState } from "@/components/shared/empty-state";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";

export function DataExplorerView() {
  const { types, refreshTypes } = useHomestead();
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
    ]).then(([, stats]) => {
      if (!active) return;
      setCounts(stats?.collections || {});
      setLoading(false);
    });
    return () => {
      active = false;
    };
  }, [refreshTypes]);

  const ordered = useMemo(() => {
    // Group nested subcollections immediately after their parent in lexicographical tree order.
    const byParent = new Map<string, typeof types>();
    for (const t of types) {
      const p = t.parent || "";
      const list = byParent.get(p) || [];
      list.push(t);
      byParent.set(p, list);
    }
    for (const list of byParent.values()) {
      list.sort((a, b) => {
        if (a.name === "users" && b.name !== "users") return 1;
        if (b.name === "users" && a.name !== "users") return -1;
        return a.name.localeCompare(b.name);
      });
    }
    const result: typeof types = [];
    const seen = new Set<string>();
    const visit = (parentKey: string) => {
      for (const item of byParent.get(parentKey) || []) {
        if (seen.has(item.name)) continue;
        seen.add(item.name);
        result.push(item);
        visit(item.name);
      }
    };
    visit("");
    // Include any orphans (e.g. subcollections whose parent is `users` if `users` isn't listed)
    for (const t of types) {
      if (!seen.has(t.name)) {
        seen.add(t.name);
        result.push(t);
        visit(t.name);
      }
    }
    return result;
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
      const haystack = `${t.name} ${t.parent || ""} ${title(t.name)} ${t.description || ""} ${fieldNames}`.toLowerCase();
      return haystack.includes(q);
    });
  }, [ordered, query]);

  const exportJson = async () => {
    setExporting(true);
    try {
      const out: Record<string, unknown> = { exported_at: new Date().toISOString(), collections: {} };
      const colls: Record<string, unknown> = {};
      for (const t of ordered) {
        const res = await api<{ results?: unknown[] }>(
          "GET",
          `${wildcardListPath(t.name)}?max_page_size=200`,
        ).catch(() => ({ results: [] }));
        colls[t.name] = res.results || [];
      }
      out.collections = colls;
      const blob = new Blob([JSON.stringify(out, null, 2)], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `homestead-export-${new Date().toISOString().slice(0, 10)}.json`;
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 3000);
      toast.success("Exported all collections as JSON");
    } catch (err: any) {
      toast.error(err?.message || "Export failed");
    } finally {
      setExporting(false);
    }
  };

  const downloadOpenApi = async () => {
    try {
      const spec = await api<unknown>("GET", "openapi.json");
      const blob = new Blob([JSON.stringify(spec, null, 2)], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = "homestead-openapi.json";
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 3000);
      toast.success("Downloaded OpenAPI 3.1 specification");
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

  return (
    <div className="space-y-6">
      <PageHeader
        title="Data"
        description={
          loading
            ? "Loading collections…"
            : `${ordered.length} ${ordered.length === 1 ? "collection" : "collections"} · ${totalRecords} ${totalRecords === 1 ? "record" : "records"} · single SQLite database`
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

      <div className="space-y-4">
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
                : "Create your first collection to start storing typed AEP records."
            }
            action={
              query.trim() ? (
                <Button variant="outline" onClick={() => setQuery("")}>
                  Clear filter
                </Button>
              ) : (
                <Button onClick={() => setCreateOpen(true)}>
                  <Plus className="mr-1.5 size-4" />
                  New Collection
                </Button>
              )
            }
          />
        ) : (
          <div className="grid gap-3.5 sm:grid-cols-2 lg:grid-cols-3">
            {visible.map((t) => {
              const count = counts[t.name] ?? 0;
              const depth = collectionDepth(t.name);
              const leaf = collectionLeafSegment(t.name);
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
                      <div className="space-y-1.5">
                        <div className="flex items-start justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-2 font-semibold text-foreground">
                            {depth > 1 && (
                              <CornerDownRight className="size-3.5 shrink-0 text-muted-foreground" />
                            )}
                            <span aria-hidden="true" className="text-base">
                              {collectionIcon(leaf)}
                            </span>
                            <span className="truncate">{title(leaf)}</span>
                          </div>
                          <Badge variant="secondary" className="shrink-0 font-normal">
                            {count} {count === 1 ? "item" : "items"}
                          </Badge>
                        </div>
                        {t.parent && (
                          <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                            <span>in</span>
                            <Badge variant="outline" className="font-mono text-[10px] font-normal">
                              {t.parent}
                            </Badge>
                          </div>
                        )}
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
      </div>
    </div>
  );
}

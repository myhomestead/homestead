import { useEffect, useMemo, useState } from "react";
import { Code2, Database, Download, FileJson, Plus, Search } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { collectionIcon, title, words } from "@/lib/format";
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
  const [counts, setCounts] = useState<Record<string, number> | null>(null);
  const [loadError, setLoadError] = useState("");
  const [loading, setLoading] = useState(true);
  const [exporting, setExporting] = useState(false);
  const [query, setQuery] = useState("");
  const [createOpen, setCreateOpen] = useState(false);

  useEffect(() => {
    let active = true;
    Promise.all([
      api<{ results?: unknown[] }>("GET", "types"),
      api<{ collections?: Record<string, number> }>("GET", "homestead/stats").catch(() => null),
    ]).then(async ([, stats]) => {
      await refreshTypes();
      if (!active) return;
      setCounts(stats?.collections || null);
      setLoading(false);
    }).catch((error) => { if (active) { setLoadError(error?.message || "Could not load collections"); setLoading(false); } });
    return () => {
      active = false;
    };
  }, [refreshTypes]);

  const ordered = useMemo(() => {
    return [...types].sort((a, b) => {
      if (a.name === "users" && b.name !== "users") return 1;
      if (b.name === "users" && a.name !== "users") return -1;
      return a.name.localeCompare(b.name);
    });
  }, [types]);

  const totalRecords = useMemo(
    () => ordered.reduce((sum, t) => sum + (Number(counts?.[t.name]) || 0), 0),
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
      const out: Record<string, unknown> = { exported_at: new Date().toISOString(), collections: {} };
      const colls: Record<string, unknown> = {};
      for (const t of ordered) {
        const rows: unknown[] = [];
        let pageToken: string | undefined;
        do {
          const params = new URLSearchParams({ max_page_size: "200" });
          if (pageToken) params.set("page_token", pageToken);
          const res = await api<{ results?: unknown[]; next_page_token?: string }>("GET", `${t.name}?${params}`);
          rows.push(...(res.results || []));
          pageToken = res.next_page_token || undefined;
        } while (pageToken);
        colls[t.name] = rows;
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
            : `${ordered.length} ${ordered.length === 1 ? "collection" : "collections"}${counts ? ` · ${totalRecords} ${totalRecords === 1 ? "record" : "records"}` : ""}`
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

        {loadError ? <p role="alert" className="text-sm text-destructive">Could not load collections: {loadError}</p> : loading ? (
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
              const count = counts?.[t.name];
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
                        {count !== undefined && <Badge variant="secondary" className="shrink-0 font-normal">
                          {count} {count === 1 ? "item" : "items"}
                        </Badge>}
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

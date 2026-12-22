import { useCallback, useEffect, useState, type FormEvent } from "react";
import { FolderTree, Pencil, Plus, Search, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import {
  collectionIcon,
  collectionLeafSegment,
  encodePathSegments,
  prettyValue,
  title,
  when,
  wildcardListPath,
  words,
} from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { CollectionSchemaDialog } from "../components/CollectionSchemaDialog";
import { PageHeader } from "@/components/shared/page-header";
import { EmptyState } from "@/components/shared/empty-state";
import { SchemaForm } from "../components/SchemaForm";
import { Card, CardContent } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Badge } from "@/components/ui/badge";
import { Skeleton } from "@/components/ui/skeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

function fieldNamesOf(fields: any): string[] {
  if (!fields) return [];
  if (Array.isArray(fields)) {
    return fields.map((f: any) => String(f?.name || "")).filter(Boolean);
  }
  return Object.keys(fields);
}

function looksLikeCel(q: string): boolean {
  return /(==|!=|<=|>=|<|>|\bAND\b|\bOR\b|\bIN\b|\.contains\(|\.startsWith\()/i.test(q);
}

export function CollectionView({ name, parent }: { name: string; parent?: string }) {
  const { types, navigate, refreshTypes } = useHomestead();
  const type = types.find((t) => t.name === name);
  const leaf = collectionLeafSegment(name);
  const parentCollection =
    type?.parent || (name.includes("/") ? name.split("/").slice(0, -1).join("/") : undefined);
  const childCollections = types.filter((t) => t.parent === name);

  const [records, setRecords] = useState<any[]>([]);
  const [nextToken, setNextToken] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [search, setSearch] = useState("");
  const [appliedQuery, setAppliedQuery] = useState("");
  const [createOpen, setCreateOpen] = useState(false);
  const [selectedParent, setSelectedParent] = useState(parent || "");
  const [parentOptions, setParentOptions] = useState<any[]>([]);
  const [editSchemaOpen, setEditSchemaOpen] = useState(false);
  const [deleteOpen, setDeleteOpen] = useState(false);
  const [forceDelete, setForceDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);

  const listEndpoint = parent
    ? `${encodePathSegments(parent)}/${encodeURIComponent(leaf)}`
    : wildcardListPath(name);

  const load = useCallback(
    async (pageToken?: string, query = appliedQuery) => {
      setLoading(true);
      setError("");
      try {
        const params = new URLSearchParams();
        params.set("max_page_size", "50");
        if (pageToken) params.set("page_token", pageToken);
        if (query && looksLikeCel(query)) {
          params.set("filter", query);
        }
        const res = await api<any>("GET", `${listEndpoint}?${params.toString()}`);
        let rows = res.results || [];
        if (query && !looksLikeCel(query)) {
          const needle = query.toLowerCase();
          rows = rows.filter((r: any) => JSON.stringify(r).toLowerCase().includes(needle));
        }
        setRecords(rows);
        setNextToken(res.next_page_token || null);
      } catch (e: any) {
        setError(e?.message || String(e));
      } finally {
        setLoading(false);
      }
    },
    [listEndpoint, appliedQuery],
  );

  useEffect(() => {
    setSearch("");
    setAppliedQuery("");
    setSelectedParent(parent || "");
    load(undefined, "");
  }, [name, parent]);

  useEffect(() => {
    if (!createOpen || !parentCollection || parent) return;
    let active = true;
    api<{ results?: any[] }>("GET", `${wildcardListPath(parentCollection)}?max_page_size=100`)
      .then((res) => {
        if (!active) return;
        const opts = res.results || [];
        setParentOptions(opts);
        if (!selectedParent && opts.length > 0 && opts[0]?.path) {
          setSelectedParent(opts[0].path);
        }
      })
      .catch(() => {
        if (active) setParentOptions([]);
      });
    return () => {
      active = false;
    };
  }, [createOpen, parentCollection, parent]);

  const handleSearch = (e: FormEvent) => {
    e.preventDefault();
    const q = search.trim();
    setAppliedQuery(q);
    load(undefined, q);
  };

  const allFieldNames = fieldNamesOf(type?.fields);
  const columns = allFieldNames.slice(0, 4);
  const showParentColumn = Boolean(parentCollection && !parent);

  const handleDeleteCollection = async () => {
    setDeleting(true);
    try {
      const qs = forceDelete ? "?force=true" : "";
      await api("DELETE", `types/${encodePathSegments(name)}${qs}`);
      await refreshTypes();
      toast.success(`Deleted collection "${name}"`);
      setDeleteOpen(false);
      navigate("#/data");
    } catch (e: any) {
      toast.error(e?.message || "Could not delete collection");
    } finally {
      setDeleting(false);
    }
  };

  return (
    <div className="space-y-6">
      <PageHeader
        backHref={parent ? `#/r/${parent}` : "#/data"}
        backLabel={parent ? parent : "Data Explorer"}
        title={
          <span className="flex flex-wrap items-center gap-2.5">
            <span aria-hidden="true">{collectionIcon(leaf)}</span>
            <span>{title(leaf)}</span>
            {parentCollection && (
              <Badge variant="outline" className="font-mono text-xs font-normal">
                {parent ? `under ${parent}` : `in ${parentCollection}`}
              </Badge>
            )}
          </span>
        }
        description={
          parent
            ? `Subcollection records under ${parent}`
            : type?.description || `Records in the ${name} collection`
        }
        actions={
          <div className="flex flex-wrap items-center gap-2">
            {parent && (
              <Button variant="ghost" size="sm" onClick={() => navigate(`#/c/${name}`)}>
                All {words(leaf)}
              </Button>
            )}
            {name !== "users" && type && (
              <>
                <Button variant="outline" size="sm" onClick={() => setEditSchemaOpen(true)}>
                  <Pencil className="mr-1.5 size-3.5" />
                  Edit schema
                </Button>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => {
                    setForceDelete(records.length > 0);
                    setDeleteOpen(true);
                  }}
                >
                  <Trash2 className="mr-1.5 size-3.5 text-destructive" />
                  Delete
                </Button>
              </>
            )}
            <Button size="sm" onClick={() => setCreateOpen(true)}>
              <Plus className="mr-1.5 size-4" />
              New {words(leaf).replace(/s$/, "")}
            </Button>
          </div>
        }
      />

      {childCollections.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
          <FolderTree className="size-3.5" />
          <span>Subcollections:</span>
          {childCollections.map((child) => (
            <a key={child.name} href={`#/c/${child.name}`}>
              <Badge variant="secondary" className="font-mono text-[11px] hover:bg-secondary/80">
                {child.name}
              </Badge>
            </a>
          ))}
        </div>
      )}

      <form onSubmit={handleSearch} className="flex gap-2">
        <div className="relative flex-1">
          <Search className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder='Search text or CEL filter (e.g. status == "open")…'
            className="pl-9"
          />
        </div>
        <Button type="submit" variant="secondary">
          Filter
        </Button>
        {appliedQuery && (
          <Button
            type="button"
            variant="ghost"
            onClick={() => {
              setSearch("");
              setAppliedQuery("");
              load(undefined, "");
            }}
          >
            Clear
          </Button>
        )}
      </form>

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {loading ? (
        <div className="space-y-2">
          <Skeleton className="h-10 w-full" />
          <Skeleton className="h-10 w-full" />
          <Skeleton className="h-10 w-full" />
        </div>
      ) : records.length === 0 ? (
        <EmptyState
          icon={collectionIcon(leaf)}
          title={`No ${words(leaf)} yet`}
          detail={appliedQuery ? "Try clearing or adjusting your filter." : "Create your first record to get started."}
          action={
            !appliedQuery && (
              <Button onClick={() => setCreateOpen(true)}>
                <Plus className="mr-1.5 size-4" />
                Add record
              </Button>
            )
          }
        />
      ) : (
        <Card>
          <CardContent className="p-0">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>ID</TableHead>
                  {showParentColumn && <TableHead>Parent</TableHead>}
                  {columns.map((c) => (
                    <TableHead key={c} className="capitalize">
                      {words(c)}
                    </TableHead>
                  ))}
                  <TableHead className="text-right">Updated</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {records.map((r) => {
                  const recData = r.data || r;
                  const recPath = r.path || `${name}/${r.id}`;
                  return (
                    <TableRow
                      key={recPath}
                      className="cursor-pointer"
                      onClick={() => navigate(`#/r/${recPath}`)}
                    >
                      <TableCell className="font-mono text-xs font-medium text-primary">
                        <a href={`#/r/${recPath}`} onClick={(e) => e.stopPropagation()} className="hover:underline">
                          {r.id}
                        </a>
                      </TableCell>
                      {showParentColumn && (
                        <TableCell className="font-mono text-xs text-muted-foreground">
                          {r.parent ? (
                            <a
                              href={`#/r/${r.parent}`}
                              onClick={(e) => e.stopPropagation()}
                              className="text-primary hover:underline"
                            >
                              {r.parent}
                            </a>
                          ) : (
                            "—"
                          )}
                        </TableCell>
                      )}
                      {columns.map((c) => (
                        <TableCell key={c} className="max-w-xs truncate text-sm">
                          {prettyValue(recData[c]) || <span className="text-muted-foreground">—</span>}
                        </TableCell>
                      ))}
                      <TableCell className="text-right text-xs text-muted-foreground">
                        {when(r.update_time)}
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          </CardContent>
        </Card>
      )}

      {nextToken && (
        <div className="flex justify-center">
          <Button variant="outline" onClick={() => load(nextToken)}>
            Load next page
          </Button>
        </div>
      )}

      {allFieldNames.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
          <span>Schema fields:</span>
          {allFieldNames.map((f) => (
            <Badge key={f} variant="secondary" className="font-mono text-[11px]">
              {f}
            </Badge>
          ))}
        </div>
      )}

      <CollectionSchemaDialog
        open={editSchemaOpen}
        onOpenChange={setEditSchemaOpen}
        initial={type}
        onSaved={async () => {
          await refreshTypes();
        }}
      />

      <Dialog open={deleteOpen} onOpenChange={setDeleteOpen}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>Delete "{name}" collection?</DialogTitle>
            <DialogDescription>
              This removes the collection schema from your backend. Referenced or parent collections cannot be deleted until references and subcollections are removed.
            </DialogDescription>
          </DialogHeader>
          {records.length > 0 && (
            <label className="flex items-center gap-2 rounded-lg border border-destructive/30 bg-destructive/5 p-3 text-xs">
              <input
                type="checkbox"
                checked={forceDelete}
                onChange={(e) => setForceDelete(e.target.checked)}
              />
              <span>
                Force delete even though this collection currently has live records
              </span>
            </label>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setDeleteOpen(false)}>
              Cancel
            </Button>
            <Button
              type="button"
              variant="destructive"
              disabled={deleting}
              onClick={handleDeleteCollection}
            >
              {deleting ? "Deleting…" : "Delete collection"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <Dialog open={createOpen} onOpenChange={setCreateOpen}>
        <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>New {words(leaf).replace(/s$/, "")}</DialogTitle>
            {parent && (
              <DialogDescription>
                Creating under <code className="font-mono">{parent}</code>
              </DialogDescription>
            )}
          </DialogHeader>
          {parentCollection && !parent && (
            <div className="space-y-1.5 pb-2">
              <Label htmlFor="create-parent-record">Parent record ({parentCollection})</Label>
              {parentOptions.length > 0 ? (
                <select
                  id="create-parent-record"
                  value={selectedParent}
                  onChange={(e) => setSelectedParent(e.target.value)}
                  className="h-9 w-full rounded-md border border-input bg-background px-2.5 font-mono text-xs"
                >
                  <option value="">Select a parent record…</option>
                  {parentOptions.map((p) => {
                    const label = p.title || p.name || p.display_name || p.id;
                    return (
                      <option key={p.path} value={p.path}>
                        {p.path} {label && label !== p.id ? `(${label})` : ""}
                      </option>
                    );
                  })}
                </select>
              ) : (
                <Input
                  id="create-parent-record"
                  value={selectedParent}
                  onChange={(e) => setSelectedParent(e.target.value)}
                  placeholder={`${parentCollection}/...`}
                  className="font-mono text-xs"
                />
              )}
            </div>
          )}
          <SchemaForm
            type={type}
            submitLabel="Create"
            onCancel={() => setCreateOpen(false)}
            onSubmit={async (payload) => {
              const effectiveParent = parent || selectedParent.trim();
              if (parentCollection && !effectiveParent) {
                toast.error(`Select a parent record in ${parentCollection}`);
                return;
              }
              const postEndpoint = parentCollection
                ? `${encodePathSegments(effectiveParent)}/${encodeURIComponent(leaf)}`
                : encodePathSegments(name);
              const created = await api<any>("POST", postEndpoint, payload);
              toast.success("Record created");
              setCreateOpen(false);
              navigate(`#/r/${created.path || `${name}/${created.id}`}`);
            }}
          />
        </DialogContent>
      </Dialog>
    </div>
  );
}

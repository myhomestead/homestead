import { useCallback, useEffect, useState, type FormEvent } from "react";
import { Plus, Search } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { collectionIcon, prettyValue, title, when, words } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { EmptyState } from "@/components/shared/empty-state";
import { SchemaForm } from "../components/SchemaForm";
import { Card, CardContent } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Badge } from "@/components/ui/badge";
import { Skeleton } from "@/components/ui/skeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";

function looksLikeCel(q: string): boolean {
  return /(==|!=|<=|>=|<|>|\bAND\b|\bOR\b|\bIN\b|\.contains\(|\.startsWith\()/i.test(q);
}

export function CollectionView({ name }: { name: string }) {
  const { types, navigate } = useHomestead();
  const type = types.find((t) => t.name === name);
  const [records, setRecords] = useState<any[]>([]);
  const [nextToken, setNextToken] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [search, setSearch] = useState("");
  const [appliedQuery, setAppliedQuery] = useState("");
  const [createOpen, setCreateOpen] = useState(false);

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
        const res = await api<any>("GET", `${name}?${params.toString()}`);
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
    [name, appliedQuery],
  );

  useEffect(() => {
    setSearch("");
    setAppliedQuery("");
    load(undefined, "");
  }, [name]);

  const handleSearch = (e: FormEvent) => {
    e.preventDefault();
    const q = search.trim();
    setAppliedQuery(q);
    load(undefined, q);
  };

  const columns = Object.keys(type?.fields || {}).slice(0, 4);

  return (
    <div className="space-y-6">
      <PageHeader
        backHref="#/data"
        backLabel="Data Explorer"
        title={
          <span className="flex items-center gap-2.5">
            <span aria-hidden="true">{collectionIcon(name)}</span>
            <span>{title(name)}</span>
          </span>
        }
        description={type?.description || `Records in the ${name} collection`}
        actions={
          <Button onClick={() => setCreateOpen(true)}>
            <Plus className="mr-1.5 size-4" />
            New {words(name).replace(/s$/, "")}
          </Button>
        }
      />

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
          icon={collectionIcon(name)}
          title={`No ${words(name)} yet`}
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
                  return (
                    <TableRow
                      key={r.id}
                      className="cursor-pointer"
                      onClick={() => navigate(`#/r/${name}/${r.id}`)}
                    >
                      <TableCell className="font-mono text-xs font-medium text-primary">
                        <a href={`#/r/${name}/${r.id}`} onClick={(e) => e.stopPropagation()} className="hover:underline">
                          {r.id}
                        </a>
                      </TableCell>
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

      {type?.fields && (
        <div className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
          <span>Schema fields:</span>
          {Object.keys(type.fields).map((f) => (
            <Badge key={f} variant="secondary" className="font-mono text-[11px]">
              {f}
            </Badge>
          ))}
        </div>
      )}

      <Dialog open={createOpen} onOpenChange={setCreateOpen}>
        <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>New {words(name).replace(/s$/, "")}</DialogTitle>
          </DialogHeader>
          <SchemaForm
            type={type}
            submitLabel="Create"
            onCancel={() => setCreateOpen(false)}
            onSubmit={async (payload) => {
              const created = await api<any>("POST", name, payload);
              toast.success("Record created");
              setCreateOpen(false);
              navigate(`#/r/${name}/${created.id}`);
            }}
          />
        </DialogContent>
      </Dialog>
    </div>
  );
}

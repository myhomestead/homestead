import { useCallback, useEffect, useState } from "react";
import { Edit3, History, RotateCcw, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { prettyValue, title, when, words } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { SchemaForm } from "../components/SchemaForm";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Skeleton } from "@/components/ui/skeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";

export function RecordView({ name, id }: { name: string; id: string }) {
  const { types, navigate } = useHomestead();
  const type = types.find((t) => t.name === name);
  const [record, setRecord] = useState<any>(null);
  const [revisions, setRevisions] = useState<any[]>([]);
  const [editing, setEditing] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  const load = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      const [rec, revs] = await Promise.all([
        api<any>("GET", `${name}/${id}`),
        api<any>("GET", `${name}/${id}/revisions`).catch(() => ({ results: [] })),
      ]);
      setRecord(rec);
      setRevisions(revs?.results || []);
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setLoading(false);
    }
  }, [name, id]);

  useEffect(() => {
    load();
  }, [load]);

  if (loading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-8 w-56" />
        <Skeleton className="h-48 w-full rounded-xl" />
      </div>
    );
  }

  if (error || !record) {
    return (
      <div className="space-y-4">
        <PageHeader title="Record not found" backHref={`#/c/${name}`} backLabel={title(name)} />
        <Alert variant="destructive">
          <AlertDescription>{error || "Unable to load record."}</AlertDescription>
        </Alert>
      </div>
    );
  }

  const dataObj: Record<string, any> = record.data || record;
  const metaKeys = new Set(["path", "id", "collection", "owner", "revision", "create_time", "update_time", "delete_time", "__etag", "data"]);
  const entries = Object.entries(dataObj).filter(([k]) => !metaKeys.has(k));

  const handleDelete = async () => {
    if (!window.confirm("Delete this record? You can restore it later from history.")) return;
    try {
      const headers: Record<string, string> = {};
      if (record.__etag) headers["If-Match"] = record.__etag;
      await api("DELETE", `${name}/${id}`, undefined, headers);
      toast.success("Record deleted");
      navigate(`#/c/${name}`);
    } catch (e: any) {
      toast.error(e?.message || String(e));
    }
  };

  const handleUndelete = async () => {
    try {
      await api("POST", `${name}/${id}:undelete`, {});
      toast.success("Record restored");
      await load();
    } catch (e: any) {
      toast.error(e?.message || String(e));
    }
  };

  return (
    <div className="space-y-6">
      <PageHeader
        backHref={`#/c/${name}`}
        backLabel={title(name)}
        title={
          <span className="flex items-center gap-2.5">
            <span>{dataObj.title || dataObj.name || dataObj.display_name || id}</span>
            <Badge variant="secondary" className="font-mono text-xs">
              r{record.revision ?? 1}
            </Badge>
          </span>
        }
        description={`Updated ${when(record.update_time)}`}
        actions={
          <>
            {!editing && (
              <Button variant="outline" size="sm" onClick={() => setEditing(true)}>
                <Edit3 className="mr-1.5 size-4" />
                Edit
              </Button>
            )}
            {record.delete_time ? (
              <Button size="sm" onClick={handleUndelete}>
                <RotateCcw className="mr-1.5 size-4" />
                Restore
              </Button>
            ) : (
              <Button variant="destructive" size="sm" onClick={handleDelete}>
                <Trash2 className="mr-1.5 size-4" />
                Delete
              </Button>
            )}
          </>
        }
      />

      {editing ? (
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Edit record</CardTitle>
          </CardHeader>
          <CardContent>
            <SchemaForm
              type={type}
              initialData={dataObj}
              submitLabel="Save changes"
              onCancel={() => setEditing(false)}
              onSubmit={async (payload) => {
                const headers: Record<string, string> = {};
                if (record.__etag) headers["If-Match"] = record.__etag;
                await api("PATCH", `${name}/${id}`, payload, headers);
                toast.success("Changes saved");
                setEditing(false);
                await load();
              }}
            />
          </CardContent>
        </Card>
      ) : (
        <Card>
          <CardContent className="divide-y divide-border py-2">
            {entries.map(([k, v]) => (
              <div key={k} className="grid gap-1 py-3 sm:grid-cols-3 sm:gap-4">
                <div className="text-xs font-medium uppercase tracking-wider text-muted-foreground">
                  {words(k)}
                </div>
                <div className="sm:col-span-2 text-sm text-foreground break-words">
                  {typeof v === "object" &&
                  v !== null &&
                  !("amount_minor" in v) &&
                  !("amount" in v && "currency_code" in v) ? (
                    <pre className="overflow-x-auto rounded-lg bg-muted/60 p-2.5 font-mono text-xs">
                      {JSON.stringify(v, null, 2)}
                    </pre>
                  ) : (
                    prettyValue(v) || <span className="text-muted-foreground">—</span>
                  )}
                </div>
              </div>
            ))}
          </CardContent>
        </Card>
      )}

      {revisions.length > 0 && (
        <Card>
          <CardHeader className="pb-3">
            <CardTitle className="flex items-center gap-2 text-base">
              <History className="size-4 text-primary" />
              Revision history
            </CardTitle>
          </CardHeader>
          <CardContent className="divide-y divide-border py-1">
            {revisions.map((rev, i) => (
              <div key={rev.revision ?? i} className="flex items-center justify-between gap-3 py-2.5 text-sm">
                <div className="flex items-center gap-2">
                  <Badge variant="outline" className="font-mono text-xs">
                    r{rev.revision}
                  </Badge>
                  <span className="text-muted-foreground">{rev.actor || "system"}</span>
                </div>
                <span className="text-xs text-muted-foreground">{when(rev.create_time || rev.time)}</span>
              </div>
            ))}
          </CardContent>
        </Card>
      )}
    </div>
  );
}

import { Fragment, useCallback, useEffect, useMemo, useState } from "react";
import {
  BotOff,
  Edit3,
  Folder,
  FolderTree,
  History,
  Lock,
  Plus,
  RotateCcw,
  Share2,
  Trash2,
  Users,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import {
  collectionKeyFromRecordPath,
  collectionLeafSegment,
  encodePathSegments,
  parentPathFromRecordPath,
  prettyValue,
  recordAncestors,
  recordIdFromPath,
  title,
  when,
  words,
} from "@/lib/format";
import { useHomestead, type CollectionType } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { SchemaForm } from "../components/SchemaForm";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import {
  Breadcrumb,
  BreadcrumbItem,
  BreadcrumbLink,
  BreadcrumbList,
  BreadcrumbPage,
  BreadcrumbSeparator,
} from "@/components/ui/breadcrumb";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { Skeleton } from "@/components/ui/skeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

export function RecordView({ recordPath }: { recordPath: string }) {
  const { me, types, navigate } = useHomestead();
  const name = collectionKeyFromRecordPath(recordPath);
  const id = recordIdFromPath(recordPath);
  const leaf = collectionLeafSegment(name);
  const parentPath = parentPathFromRecordPath(recordPath);
  const ancestors = useMemo(() => recordAncestors(recordPath), [recordPath]);
  const apiPath = encodePathSegments(recordPath);

  const type = types.find((t) => t.name === name);
  const childCollections = useMemo(
    () => types.filter((t) => t.parent === name),
    [types, name],
  );

  const [record, setRecord] = useState<any>(null);
  const [revisions, setRevisions] = useState<any[]>([]);
  const [grants, setGrants] = useState<any[]>([]);
  const [childRecords, setChildRecords] = useState<Record<string, any[]>>({});
  const [creatingChild, setCreatingChild] = useState<CollectionType | null>(null);
  const [deleteConfirmOpen, setDeleteConfirmOpen] = useState(false);
  const [deletingRecord, setDeletingRecord] = useState(false);
  const [cascadeDeleteError, setCascadeDeleteError] = useState<string | null>(null);
  const [cascadeDeleting, setCascadeDeleting] = useState(false);
  const [shareOpen, setShareOpen] = useState(false);
  const [shareSubject, setShareSubject] = useState("");
  const [shareVerbs, setShareVerbs] = useState("read");
  const [editing, setEditing] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  const loadChildren = useCallback(async () => {
    if (childCollections.length === 0) {
      setChildRecords({});
      return;
    }
    const entries = await Promise.all(
      childCollections.map(async (child) => {
        const childLeaf = collectionLeafSegment(child.name);
        const res = await api<{ results?: any[] }>(
          "GET",
          `${apiPath}/${encodeURIComponent(childLeaf)}?max_page_size=25`,
        ).catch(() => ({ results: [] }));
        return [child.name, res.results || []] as const;
      }),
    );
    setChildRecords(Object.fromEntries(entries));
  }, [apiPath, childCollections]);

  const load = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      const [rec, revs, grs] = await Promise.all([
        api<any>("GET", apiPath),
        api<any>("GET", `${apiPath}/revisions`).catch(() => ({ results: [] })),
        api<any>("GET", `${apiPath}/grants`).catch(() => ({ results: [] })),
      ]);
      setRecord(rec);
      setRevisions(revs?.results || []);
      setGrants(grs?.results || []);
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setLoading(false);
    }
  }, [apiPath]);

  useEffect(() => {
    load();
  }, [load]);

  useEffect(() => {
    if (record) {
      loadChildren();
    }
  }, [record, loadChildren]);

  const backHref = parentPath
    ? `#/c/${name}?parent=${encodeURIComponent(parentPath)}`
    : `#/c/${name}`;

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
        <PageHeader title="Record not found" backHref={backHref} backLabel={title(leaf)} />
        <Alert variant="destructive">
          <AlertDescription>{error || "Unable to load record."}</AlertDescription>
        </Alert>
      </div>
    );
  }

  const dataObj: Record<string, any> = record.data || record;
  const metaKeys = new Set([
    "path",
    "parent",
    "id",
    "collection",
    "owner",
    "revision",
    "create_time",
    "update_time",
    "delete_time",
    "__etag",
    "data",
  ]);
  const entries = Object.entries(dataObj).filter(([k]) => !metaKeys.has(k));

  const handleDelete = async () => {
    setDeletingRecord(true);
    try {
      const headers: Record<string, string> = {};
      if (record.__etag) headers["If-Match"] = record.__etag;
      await api("DELETE", apiPath, undefined, headers);
      toast.success("Record deleted");
      setDeleteConfirmOpen(false);
      navigate(backHref);
    } catch (e: any) {
      setDeleteConfirmOpen(false);
      if (e?.status === 409) {
        setCascadeDeleteError(
          e?.message || "This record has nested child records. Delete it and all descendants?",
        );
        return;
      }
      toast.error(e?.message || String(e));
    } finally {
      setDeletingRecord(false);
    }
  };

  const handleCascadeDelete = async () => {
    setCascadeDeleting(true);
    try {
      const headers: Record<string, string> = {};
      if (record.__etag) headers["If-Match"] = record.__etag;
      await api("DELETE", `${apiPath}?force=true`, undefined, headers);
      toast.success("Record and nested children deleted");
      setCascadeDeleteError(null);
      navigate(backHref);
    } catch (e: any) {
      toast.error(e?.message || String(e));
    } finally {
      setCascadeDeleting(false);
    }
  };

  const handleUndelete = async () => {
    try {
      await api("POST", `${apiPath}:undelete`, {});
      toast.success("Record restored");
      await load();
    } catch (e: any) {
      toast.error(e?.message || String(e));
    }
  };

  const owner = String(record.owner || "household");
  const isHousehold = owner === "household" || owner === "groups/household";
  const hideFromAiGrant = grants.find(
    (g) => g.subject === "*" && g.effect === "deny" && String(g.condition || "").trim() === "actor.is_agent",
  );

  const toggleHideFromAi = async (checked: boolean) => {
    try {
      if (checked && !hideFromAiGrant) {
        await api("POST", "grants", {
          subject: "*",
          resource: recordPath,
          verbs: ["*"],
          effect: "deny",
          condition: "actor.is_agent",
        });
        toast.success("Hidden from AI assistants");
      } else if (!checked && hideFromAiGrant) {
        await api("DELETE", `grants/${encodeURIComponent(hideFromAiGrant.id)}`);
        toast.success("Visible to AI assistants again");
      }
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not update AI visibility");
    }
  };

  const toggleOwnerVisibility = async () => {
    if (!me?.principal) return;
    const nextOwner = isHousehold ? me.principal : "groups/household";
    try {
      const headers: Record<string, string> = {};
      if (record.__etag) headers["If-Match"] = record.__etag;
      await api("PATCH", apiPath, { owner: nextOwner }, headers);
      toast.success(isHousehold ? "Changed to private" : "Shared with default group");
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not change visibility");
    }
  };

  const handleQuickShare = async () => {
    if (!shareSubject.trim()) {
      toast.error("Enter a user, group, or app path (e.g. users/sam)");
      return;
    }
    const verbs = shareVerbs
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    try {
      await api("POST", "grants", {
        subject: shareSubject.trim(),
        resource: recordPath,
        verbs: verbs.length > 0 ? verbs : ["read"],
        effect: "allow",
      });
      toast.success(`Shared with ${shareSubject.trim()}`);
      setShareSubject("");
      setShareOpen(false);
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not share record");
    }
  };

  return (
    <div className="space-y-6">
      {ancestors.length > 0 && (
        <Breadcrumb>
          <BreadcrumbList className="font-mono text-xs">
            <BreadcrumbItem>
              <BreadcrumbLink href="#/data">data</BreadcrumbLink>
            </BreadcrumbItem>
            {ancestors.map((anc) => (
              <Fragment key={anc.path}>
                <BreadcrumbSeparator />
                <BreadcrumbItem>
                  <BreadcrumbLink href={`#/r/${anc.path}`}>
                    {anc.segment}/{anc.id}
                  </BreadcrumbLink>
                </BreadcrumbItem>
              </Fragment>
            ))}
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbLink href={backHref}>{leaf}</BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbPage>{id}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
      )}

      <PageHeader
        backHref={backHref}
        backLabel={title(leaf)}
        title={
          <span className="flex items-center gap-2.5">
            <span>{dataObj.title || dataObj.name || dataObj.display_name || id}</span>
            <Badge variant="secondary" className="font-mono text-xs">
              r{record.revision ?? 1}
            </Badge>
          </span>
        }
        description={
          <span className="flex flex-wrap items-center gap-2">
            <code className="font-mono text-xs">{recordPath}</code>
            <span>· Updated {when(record.update_time)}</span>
          </span>
        }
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
              <Button variant="destructive" size="sm" onClick={() => setDeleteConfirmOpen(true)}>
                <Trash2 data-icon="inline-start" />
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
                await api("PATCH", apiPath, payload, headers);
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
            {record.parent && (
              <div className="grid gap-1 py-3 sm:grid-cols-3 sm:gap-4">
                <div className="text-xs font-medium uppercase tracking-wider text-muted-foreground">
                  Parent
                </div>
                <div className="sm:col-span-2 text-sm">
                  <a href={`#/r/${record.parent}`} className="font-mono text-primary hover:underline">
                    {record.parent}
                  </a>
                </div>
              </div>
            )}
            {entries.map(([k, v]) => (
              <div key={k} className="grid gap-1 py-3 sm:grid-cols-3 sm:gap-4">
                <div className="text-xs font-medium uppercase tracking-wider text-muted-foreground">
                  {words(k)}
                </div>
                <div className="sm:col-span-2 text-sm text-foreground break-words">
                  {typeof v === "object" && v !== null && !("amount_minor" in v) ? (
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

      {childCollections.length > 0 && (
        <Card>
          <CardHeader className="pb-3">
            <CardTitle className="flex items-center gap-2 text-base">
              <FolderTree className="size-4 text-primary" />
              Subcollections
            </CardTitle>
          </CardHeader>
          <CardContent className="space-y-4">
            {childCollections.map((child) => {
              const childLeaf = collectionLeafSegment(child.name);
              const items = childRecords[child.name] || [];
              const childListHref = `#/c/${child.name}?parent=${encodeURIComponent(recordPath)}`;
              return (
                <div key={child.name} className="rounded-lg border border-border p-3 space-y-2.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <Folder className="size-4 text-primary" />
                      <a href={childListHref} className="font-mono text-sm font-semibold hover:underline">
                        {childLeaf}
                      </a>
                      <Badge variant="secondary" className="text-[11px] font-normal">
                        {items.length}
                      </Badge>
                    </div>
                    <div className="flex items-center gap-2">
                      <Button variant="ghost" size="sm" className="h-7 text-xs" onClick={() => navigate(childListHref)}>
                        View all
                      </Button>
                      <Button
                        variant="outline"
                        size="sm"
                        className="h-7 text-xs"
                        onClick={() => setCreatingChild(child)}
                      >
                        <Plus className="mr-1 size-3.5" />
                        New {words(childLeaf).replace(/s$/, "")}
                      </Button>
                    </div>
                  </div>
                  {items.length > 0 ? (
                    <div className="divide-y divide-border rounded-md border border-border/70">
                      {items.slice(0, 5).map((item) => {
                        const itemPath = item.path || `${recordPath}/${childLeaf}/${item.id}`;
                        const label = item.title || item.name || item.display_name || item.id;
                        return (
                          <a
                            key={itemPath}
                            href={`#/r/${itemPath}`}
                            className="flex items-center justify-between gap-2 px-3 py-2 text-xs hover:bg-muted/40"
                          >
                            <div className="flex min-w-0 items-center gap-2">
                              <span className="font-mono text-primary">{item.id}</span>
                              {label !== item.id && <span className="truncate text-foreground">{label}</span>}
                            </div>
                            <span className="shrink-0 text-muted-foreground">{when(item.update_time)}</span>
                          </a>
                        );
                      })}
                    </div>
                  ) : (
                    <p className="text-xs text-muted-foreground">No {words(childLeaf)} yet.</p>
                  )}
                </div>
              );
            })}
          </CardContent>
        </Card>
      )}

      <Card>
        <CardHeader className="flex flex-row items-center justify-between gap-2 pb-3">
          <CardTitle className="flex items-center gap-2 text-base">
            <Share2 className="size-4 text-primary" />
            Sharing &amp; Access
          </CardTitle>
          <Button type="button" variant="outline" size="sm" onClick={() => setShareOpen((v) => !v)}>
            <Plus className="mr-1 size-3.5" />
            Share with…
          </Button>
        </CardHeader>
        <CardContent className="space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border px-3 py-2.5">
            <div className="flex items-center gap-2 text-sm">
              {isHousehold ? <Users className="size-4 text-primary" /> : <Lock className="size-4 text-amber-600" />}
              <span className="font-medium">
                {isHousehold ? "Shared (default group)" : `Private (${owner})`}
              </span>
              <Badge variant="outline" className="font-mono text-[11px]">
                {owner}
              </Badge>
            </div>
            {name !== "users" && me?.principal && (
              <Button type="button" variant="ghost" size="sm" onClick={toggleOwnerVisibility}>
                {isHousehold ? "Make private to me" : "Share with default group"}
              </Button>
            )}
          </div>

          <div className="flex items-center justify-between gap-3 rounded-lg border border-border px-3 py-2.5">
            <div className="flex items-center gap-2.5">
              <BotOff className="size-4 text-muted-foreground" />
              <div>
                <div className="text-sm font-medium">Hide from AI assistants</div>
                <div className="text-xs text-muted-foreground">
                  Adds an explicit deny grant for any AI agent or MCP assistant on this record.
                </div>
              </div>
            </div>
            <Switch
              checked={Boolean(hideFromAiGrant)}
              onCheckedChange={toggleHideFromAi}
              aria-label="Hide from AI assistants"
            />
          </div>

          {shareOpen && (
            <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border bg-muted/40 p-2.5">
              <Input
                placeholder="users/sam, groups/reviewers, or apps/agent"
                value={shareSubject}
                onChange={(e) => setShareSubject(e.target.value)}
                className="h-8 flex-1 min-w-44 font-mono text-xs"
              />
              <Input
                placeholder="read, update"
                value={shareVerbs}
                onChange={(e) => setShareVerbs(e.target.value)}
                className="h-8 w-32 font-mono text-xs"
              />
              <Button type="button" size="sm" className="h-8" onClick={handleQuickShare}>
                Share
              </Button>
            </div>
          )}

          {grants.length > 0 && (
            <div className="divide-y divide-border rounded-lg border border-border">
              {grants.map((gr) => (
                <div key={gr.id} className="flex items-center justify-between gap-2 px-3 py-2 text-xs">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Badge
                      variant={gr.effect === "deny" ? "destructive" : "secondary"}
                      className="text-[10px]"
                    >
                      {gr.effect}
                    </Badge>
                    <span className="font-mono font-medium">{gr.subject}</span>
                    <span className="text-muted-foreground">({(gr.verbs || []).join(", ")})</span>
                    {gr.condition && <code className="font-mono text-muted-foreground">if {gr.condition}</code>}
                  </div>
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="h-6 px-2 text-xs text-muted-foreground hover:text-destructive"
                    onClick={async () => {
                      await api("DELETE", `grants/${encodeURIComponent(gr.id)}`);
                      toast.success("Grant revoked");
                      await load();
                    }}
                  >
                    Revoke
                  </Button>
                </div>
              ))}
            </div>
          )}
        </CardContent>
      </Card>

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

      <Dialog open={Boolean(creatingChild)} onOpenChange={(o) => !o && setCreatingChild(null)}>
        <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>
              New {creatingChild ? words(collectionLeafSegment(creatingChild.name)).replace(/s$/, "") : "record"}
            </DialogTitle>
            <DialogDescription>
              Creating under <code className="font-mono">{recordPath}</code>
            </DialogDescription>
          </DialogHeader>
          {creatingChild && (
            <SchemaForm
              type={creatingChild}
              submitLabel="Create"
              onCancel={() => setCreatingChild(null)}
              onSubmit={async (payload) => {
                const childLeaf = collectionLeafSegment(creatingChild.name);
                const created = await api<any>(
                  "POST",
                  `${apiPath}/${encodeURIComponent(childLeaf)}`,
                  payload,
                );
                toast.success("Subcollection record created");
                setCreatingChild(null);
                if (created?.path) {
                  navigate(`#/r/${created.path}`);
                } else {
                  await loadChildren();
                }
              }}
            />
          )}
        </DialogContent>
      </Dialog>

      <AlertDialog open={deleteConfirmOpen} onOpenChange={setDeleteConfirmOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete this record?</AlertDialogTitle>
            <AlertDialogDescription>
              <code className="font-mono">{recordPath}</code> will be soft-deleted and can be restored from history.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={deletingRecord}
              onClick={(e) => {
                e.preventDefault();
                handleDelete();
              }}
            >
              {deletingRecord ? "Deleting…" : "Delete"}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={Boolean(cascadeDeleteError)} onOpenChange={(o) => !o && setCascadeDeleteError(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Cascade delete nested children?</AlertDialogTitle>
            <AlertDialogDescription>{cascadeDeleteError}</AlertDialogDescription>
          </AlertDialogHeader>
          <p className="text-xs text-muted-foreground">
            Using <code className="font-mono">force=true</code> soft-deletes{" "}
            <code className="font-mono">{recordPath}</code> along with all live descendant records.
          </p>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={cascadeDeleting}
              onClick={(e) => {
                e.preventDefault();
                handleCascadeDelete();
              }}
            >
              {cascadeDeleting ? "Deleting…" : "Cascade delete"}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}

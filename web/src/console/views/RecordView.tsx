import { useCallback, useEffect, useState } from "react";
import { BotOff, Edit3, History, Lock, Plus, RotateCcw, Share2, Trash2, Users } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { prettyValue, title, when, words } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { SchemaForm } from "../components/SchemaForm";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { Skeleton } from "@/components/ui/skeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";

export function RecordView({ name, id }: { name: string; id: string }) {
  const { me, types, navigate } = useHomestead();
  const type = types.find((t) => t.name === name);
  const [record, setRecord] = useState<any>(null);
  const [revisions, setRevisions] = useState<any[]>([]);
  const [grants, setGrants] = useState<any[]>([]);
  const [shareOpen, setShareOpen] = useState(false);
  const [shareSubject, setShareSubject] = useState("");
  const [shareVerbs, setShareVerbs] = useState("read");
  const [editing, setEditing] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  const load = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      const [rec, revs, grs] = await Promise.all([
        api<any>("GET", `${name}/${id}`),
        api<any>("GET", `${name}/${id}/revisions`).catch(() => ({ results: [] })),
        api<any>("GET", `${name}/${id}/grants`).catch(() => ({ results: [] })),
      ]);
      setRecord(rec);
      setRevisions(revs?.results || []);
      setGrants(grs?.results || []);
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

  const recordPath = `${name}/${id}`;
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
      await api("PATCH", recordPath, { owner: nextOwner }, headers);
      toast.success(isHousehold ? "Changed to private" : "Shared with household");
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
                {isHousehold ? "Shared with Household" : `Private (${owner})`}
              </span>
              <Badge variant="outline" className="font-mono text-[11px]">
                {owner}
              </Badge>
            </div>
            {name !== "users" && me?.principal && (
              <Button type="button" variant="ghost" size="sm" onClick={toggleOwnerVisibility}>
                {isHousehold ? "Make private to me" : "Share with Household"}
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
                placeholder="users/sam, groups/kids, or apps/helper"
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

      <a href={`#/activity?record=${encodeURIComponent(`${name}/${id}`)}`} className="inline-block text-sm text-primary hover:underline">View record activity →</a>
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

import { useEffect, useState } from "react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { title } from "@/lib/format";
import { useHomestead, type CollectionType } from "../context/HomesteadContext";
import { Card, CardContent } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

type CollectionGrantLevel = "none" | "read" | "propose" | "write";

function ConnectAgentFlow({ id, req }: { id: string; req: any }) {
  const { homestead, me, types: ctxTypes } = useHomestead();
  const [types, setTypes] = useState<CollectionType[]>(ctxTypes);
  const [includeBuilder, setIncludeBuilder] = useState(true);
  const [blobsRead, setBlobsRead] = useState(false);
  const [levels, setLevels] = useState<Record<string, CollectionGrantLevel>>({});
  const [duration, setDuration] = useState<string>("persistent");
  const [busy, setBusy] = useState(false);
  const [statusMsg, setStatusMsg] = useState("");
  const [error, setError] = useState("");

  useEffect(() => {
    if (ctxTypes.length > 0) {
      setTypes(ctxTypes);
      return;
    }
    api<{ results?: CollectionType[] }>("GET", "types")
      .then((res) => setTypes(res.results || []))
      .catch(() => {});
  }, [ctxTypes]);

  const selectableTypes = types.filter((t) => t.name !== "people" || me?.role === "admin");

  const decide = async (what: "approve" | "deny") => {
    setBusy(true);
    setError("");
    try {
      const body: Record<string, unknown> = {};
      if (what === "approve") {
        const read: string[] = [];
        const propose: string[] = [];
        const write: string[] = [];
        for (const t of selectableTypes) {
          const lvl = levels[t.name] || "none";
          if (lvl === "read") read.push(t.name);
          else if (lvl === "propose") propose.push(t.name);
          else if (lvl === "write") write.push(t.name);
        }
        body.read = read;
        body.propose = propose;
        body.write = write;
        body.blobs_read = blobsRead;
        body.include_builder = includeBuilder;
        body.read_seconds = duration === "persistent" ? null : Number(duration);
      }
      const r = await api("POST", `oauth-requests/${id}:${what}`, body);
      setStatusMsg(
        what === "approve" ? "Connected. You can go back to your assistant." : "Not connected.",
      );
      if (r?.redirect_uri) {
        window.location.href = r.redirect_uri;
      }
    } catch (err: any) {
      setError(err?.message || String(err));
      toast.error(err?.message || "Could not complete request");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="mx-auto max-w-xl py-8 space-y-5">
      <h1 className="text-2xl font-semibold tracking-tight text-foreground">
        Connect {req.client_name}?
      </h1>

      <Card>
        <CardContent className="space-y-4 pt-6">
          <p className="text-sm text-foreground">
            <strong>{req.client_name}</strong> wants to connect to{" "}
            <strong>{(homestead?.display_name as string) || "your Homestead"}</strong> over MCP.
            Choose what it can do — you can change these permissions or disconnect anytime under{" "}
            <strong>AI &amp; Agents</strong>.
          </p>

          <div className="space-y-2.5 rounded-lg border border-border bg-muted/25 p-3.5">
            <div className="flex items-start gap-2.5">
              <Checkbox
                id="agent-builder-tools"
                checked={includeBuilder}
                onCheckedChange={(v) => setIncludeBuilder(Boolean(v))}
                className="mt-0.5"
              />
              <div>
                <Label htmlFor="agent-builder-tools" className="cursor-pointer text-sm font-medium">
                  App builder &amp; schema tools
                </Label>
                <p className="text-xs text-muted-foreground">
                  Inspect schemas, build and test apps in isolated sandboxes with sample data, and
                  propose installs or schema meshes for admin approval.
                </p>
              </div>
            </div>
          </div>

          <div className="space-y-3 rounded-lg border border-border bg-muted/25 p-3.5">
            <div className="flex items-center justify-between gap-2">
              <div>
                <p className="text-sm font-medium text-foreground">Household data access</p>
                <p className="text-xs text-muted-foreground">
                  Direct writes are audited with 1-click Undo; Propose requires admin approval.
                </p>
              </div>
              <Select value={duration} onValueChange={setDuration}>
                <SelectTrigger className="h-8 w-40 text-xs">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="persistent">Until disconnected</SelectItem>
                  <SelectItem value="3600">For 1 hour</SelectItem>
                  <SelectItem value="14400">For 4 hours</SelectItem>
                  <SelectItem value="86400">For 1 day</SelectItem>
                </SelectContent>
              </Select>
            </div>

            {selectableTypes.length === 0 ? (
              <p className="text-xs text-muted-foreground">
                No household collections installed yet. Install starter apps to grant data access.
              </p>
            ) : (
              <div className="divide-y divide-border rounded-md border border-border bg-background">
                {selectableTypes.map((t) => {
                  const lvl = levels[t.name] || "none";
                  return (
                    <div
                      key={t.name}
                      className="flex items-center justify-between gap-3 px-3 py-2 text-sm"
                    >
                      <span className="font-medium text-foreground">{title(t.name)}</span>
                      <Select
                        value={lvl}
                        onValueChange={(v) =>
                          setLevels((prev) => ({
                            ...prev,
                            [t.name]: v as CollectionGrantLevel,
                          }))
                        }
                      >
                        <SelectTrigger className="h-8 w-40 text-xs">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value="none">No access</SelectItem>
                          <SelectItem value="read">Read only</SelectItem>
                          <SelectItem value="propose">Read &amp; propose</SelectItem>
                          <SelectItem value="write">Direct write</SelectItem>
                        </SelectContent>
                      </Select>
                    </div>
                  );
                })}
              </div>
            )}

            <div className="flex items-start gap-2.5 pt-1">
              <Checkbox
                id="agent-blobs-read"
                checked={blobsRead}
                onCheckedChange={(v) => setBlobsRead(Boolean(v))}
                className="mt-0.5"
              />
              <div>
                <Label htmlFor="agent-blobs-read" className="cursor-pointer text-sm font-normal">
                  Allow reading attached files (<code>read_blob</code>)
                </Label>
                <p className="text-xs text-muted-foreground">
                  Lets your assistant inspect text files and photos referenced by permitted records.
                </p>
              </div>
            </div>
          </div>

          <p className="text-xs text-muted-foreground">
            {req.loopback
              ? "Signing in finishes in the assistant on this computer. Only continue if you just started connecting it here."
              : `Signing in finishes at ${req.redirect_host}. Only continue if you trust that address.`}
          </p>

          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}

          <div className="flex flex-wrap gap-2 pt-1">
            <Button type="button" disabled={busy} onClick={() => decide("approve")}>
              Connect
            </Button>
            <Button type="button" variant="outline" disabled={busy} onClick={() => decide("deny")}>
              Don&apos;t connect
            </Button>
          </div>

          {statusMsg && <p className="text-sm font-medium text-foreground">{statusMsg}</p>}
        </CardContent>
      </Card>
    </div>
  );
}

export function AuthorizeView({ id }: { id: string }) {
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [req, setReq] = useState<any>(null);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError("");
    api("GET", `oauth-requests/${id}`)
      .then((res) => {
        if (!cancelled) setReq(res);
      })
      .catch((err: any) => {
        if (!cancelled) setError(err?.message || String(err));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [id]);

  if (loading) {
    return (
      <div className="mx-auto max-w-xl py-8 space-y-4">
        <Skeleton className="h-8 w-56" />
        <Skeleton className="h-64 w-full rounded-xl" />
      </div>
    );
  }

  if (error || !req) {
    return (
      <div className="mx-auto max-w-xl py-8">
        <Alert variant="destructive">
          <AlertDescription>{error || "Authorization request not found."}</AlertDescription>
        </Alert>
      </div>
    );
  }

  return <ConnectAgentFlow id={id} req={req} />;
}

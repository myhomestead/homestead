import { useCallback, useEffect, useState } from "react";
import { Bot, Check, Copy, KeyRound, Plus, RefreshCw, RotateCcw, Shield, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { EmptyState } from "@/components/shared/empty-state";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";

type ScopeLevel = "none" | "read" | "propose" | "extend" | "write";
type ClientKind = "app" | "agent";

function slugifyClientId(raw: string): string {
  return raw
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 48);
}

export function TokensView() {
  const { types, refreshTypes } = useHomestead();
  const [clients, setClients] = useState<any[]>([]);
  const [oauthConns, setOauthConns] = useState<any[]>([]);
  const [loading, setLoading] = useState(true);

  const [createOpen, setCreateOpen] = useState(false);
  const [creating, setCreating] = useState(false);
  const [displayName, setDisplayName] = useState("");
  const [clientId, setClientId] = useState("");
  const [clientKind, setClientKind] = useState<ClientKind>("app");
  const [idTouched, setIdTouched] = useState(false);
  const [collScopes, setCollScopes] = useState<Record<string, ScopeLevel>>({});
  const [serviceScopes, setServiceScopes] = useState<Record<string, boolean>>({
    "blobs:read": false,
    "blobs:write": false,
    "schema:read": false,
    "schema:propose": false,
    "proposals:read": false,
    "proposals:decide": false,
    "ai:use": false,
    "ai:vision": false,
  });

  const [revealedToken, setRevealedToken] = useState<{
    id: string;
    name: string;
    token: string;
  } | null>(null);
  const [copied, setCopied] = useState(false);
  const [undoPreview, setUndoPreview] = useState<{
    id: string;
    name: string;
    report: any;
  } | null>(null);
  const [undoing, setUndoing] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const [appsRes, oauthRes] = await Promise.all([
        api<{ results?: any[] }>("GET", "apps").catch(() => ({ results: [] })),
        api<{ results?: any[] }>("GET", "agent-connections").catch(() => ({ results: [] })),
        refreshTypes(),
      ]);
      // External API token clients have no bundled app version.
      setClients((appsRes.results || []).filter((a: any) => !a.version));
      setOauthConns(oauthRes.results || []);
    } finally {
      setLoading(false);
    }
  }, [refreshTypes]);

  useEffect(() => {
    load();
  }, [load]);

  const openCreate = () => {
    setDisplayName("");
    setClientId("");
    setClientKind("app");
    setIdTouched(false);
    const initial: Record<string, ScopeLevel> = {};
    for (const t of types) {
      initial[t.name] = t.name === "users" ? "none" : "read";
    }
    setCollScopes(initial);
    setServiceScopes({
      "blobs:read": false,
      "blobs:write": false,
      "schema:read": false,
      "schema:propose": false,
      "proposals:read": false,
      "proposals:decide": false,
      "ai:use": false,
      "ai:vision": false,
    });
    setCreateOpen(true);
  };

  const handleCreate = async () => {
    const cleanName = displayName.trim();
    const cleanId = (clientId.trim() || slugifyClientId(cleanName)).toLowerCase();
    if (!cleanName || !cleanId) {
      toast.error("Name and valid client ID are required");
      return;
    }
    const scopes: string[] = [];
    for (const [coll, level] of Object.entries(collScopes)) {
      if (level !== "none") scopes.push(`${coll}:${level}`);
    }
    for (const [scope, enabled] of Object.entries(serviceScopes)) {
      if (enabled) scopes.push(scope);
    }
    if (scopes.length === 0) {
      toast.error("Select at least one permission scope");
      return;
    }
    setCreating(true);
    try {
      await api("POST", `apps?id=${encodeURIComponent(cleanId)}`, {
        display_name: cleanName,
        scopes,
        client_kind: clientKind,
      });
      const issued = await api<{ token: string }>("POST", `apps/${encodeURIComponent(cleanId)}:issueToken`, {});
      setCreateOpen(false);
      setCopied(false);
      setRevealedToken({ id: cleanId, name: cleanName, token: issued.token });
      toast.success(`Issued token for "${cleanName}"`);
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not create API client");
    } finally {
      setCreating(false);
    }
  };

  const issueNewToken = async (c: any) => {
    try {
      const issued = await api<{ token: string }>("POST", `apps/${encodeURIComponent(c.id)}:issueToken`, {});
      setCopied(false);
      setRevealedToken({ id: c.id, name: c.display_name || c.id, token: issued.token });
      toast.success(`Issued fresh token for "${c.display_name || c.id}"`);
    } catch (err: any) {
      toast.error(err?.message || "Could not issue token");
    }
  };

  const previewUndo = async (c: any) => {
    try {
      const report = await api<any>("POST", `apps/${encodeURIComponent(c.id)}:undoChanges`, {
        dry_run: true,
      });
      setUndoPreview({ id: c.id, name: c.display_name || c.id, report });
    } catch (err: any) {
      toast.error(err?.message || "Could not preview undo");
    }
  };

  const confirmUndo = async () => {
    if (!undoPreview) return;
    setUndoing(true);
    try {
      const report = await api<any>("POST", `apps/${encodeURIComponent(undoPreview.id)}:undoChanges`, {
        dry_run: false,
      });
      const count = (report.restored || 0) + (report.deleted || 0);
      toast.success(`Reverted ${count} ${count === 1 ? "record" : "records"} from ${undoPreview.name}`);
      setUndoPreview(null);
    } catch (err: any) {
      toast.error(err?.message || "Undo failed");
    } finally {
      setUndoing(false);
    }
  };

  const revokeClient = async (c: any) => {
    try {
      await api("DELETE", `apps/${encodeURIComponent(c.id)}`);
      toast.success(`Revoked "${c.display_name || c.id}"`);
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not revoke client");
    }
  };

  const revokeOAuth = async (conn: any) => {
    try {
      await api("DELETE", `agent-connections/${encodeURIComponent(conn.id)}`);
      toast.success(`Disconnected "${conn.client_name || conn.id}"`);
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not disconnect OAuth client");
    }
  };

  const copyText = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      toast.success("Copied to clipboard");
    } catch {
      toast.error("Copy failed");
    }
  };

  const origin = window.location.origin;

  return (
    <div className="space-y-6">
      <PageHeader
        title="API Tokens & Clients"
        description="Manage API tokens and connected applications."
        actions={
          <Button size="sm" onClick={openCreate}>
            <Plus className="mr-1.5 size-3.5" />
            New API Token
          </Button>
        }
      />

      <Card>
        <CardHeader>
          <CardTitle className="text-base">Scoped API Token Clients</CardTitle>
          <CardDescription>
            Every write is attributed to the client ID in the change log and can be reverted with 1-click Undo.
          </CardDescription>
        </CardHeader>
        <CardContent>
          {loading ? (
            <div className="space-y-2">
              <Skeleton className="h-16 w-full" />
              <Skeleton className="h-16 w-full" />
            </div>
          ) : clients.length === 0 ? (
            <EmptyState
              icon={<KeyRound className="size-8 text-muted-foreground" />}
              title="No API token clients yet"
              detail="Create a scoped token for a Vite/Next.js frontend, Node script, CLI tool, or mobile app."
              action={
                <Button onClick={openCreate}>
                  <Plus className="mr-1.5 size-4" />
                  New API Token
                </Button>
              }
            />
          ) : (
            <div className="space-y-3">
              {clients.map((c) => (
                <div
                  key={c.id}
                  className="flex flex-col gap-3 rounded-xl border border-border p-4 sm:flex-row sm:items-center sm:justify-between"
                >
                  <div className="min-w-0 space-y-1.5">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-medium text-foreground">{c.display_name || c.id}</span>
                      <Badge variant="outline" className="font-mono text-[11px]">
                        apps/{c.id}
                      </Badge>
                      {c.client_kind === "agent" && (
                        <Badge variant="secondary" className="gap-1 text-[11px]">
                          <Bot className="size-3" />
                          Agent
                        </Badge>
                      )}
                    </div>
                    <div className="flex flex-wrap gap-1.5">
                      {(c.scopes || []).map((s: string) => (
                        <Badge key={s} variant="secondary" className="font-mono text-[11px] font-normal">
                          {s}
                        </Badge>
                      ))}
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Button type="button" variant="outline" size="sm" onClick={() => issueNewToken(c)}>
                      <RefreshCw className="mr-1.5 size-3.5" />
                      New token
                    </Button>
                    <Button type="button" variant="outline" size="sm" onClick={() => previewUndo(c)}>
                      <RotateCcw className="mr-1.5 size-3.5" />
                      Undo writes
                    </Button>
                    <Button type="button" variant="ghost" size="sm" onClick={() => revokeClient(c)}>
                      <Trash2 className="mr-1 size-3.5 text-destructive" />
                      Revoke
                    </Button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle className="text-base">Connected OAuth 2.1 Clients &amp; MCP Assistants</CardTitle>
          <CardDescription>
            Browser apps and AI assistants signed in via OAuth 2.1 + PKCE with rotating 30-day refresh tokens.
          </CardDescription>
        </CardHeader>
        <CardContent>
          {loading ? (
            <Skeleton className="h-16 w-full" />
          ) : oauthConns.length === 0 ? (
            <p className="text-sm text-muted-foreground">No active OAuth 2.1 connections yet.</p>
          ) : (
            <div className="space-y-3">
              {oauthConns.map((conn) => (
                <div
                  key={conn.id}
                  className="flex flex-col gap-3 rounded-xl border border-border p-4 sm:flex-row sm:items-center sm:justify-between"
                >
                  <div className="min-w-0 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <Shield className="size-4 text-primary" />
                      <span className="font-medium text-foreground">{conn.client_name || conn.id}</span>
                      {conn.last_used_time && (
                        <span className="text-xs text-muted-foreground">
                          Last used {when(conn.last_used_time)}
                        </span>
                      )}
                    </div>
                    <div className="flex flex-wrap gap-1.5">
                      {(conn.read_scopes || []).map((c: string) => (
                        <Badge key={`r:${c}`} variant="secondary" className="font-mono text-[11px] font-normal">
                          {c}:read
                        </Badge>
                      ))}
                      {(conn.write_scopes || []).map((c: string) => (
                        <Badge key={`w:${c}`} variant="secondary" className="font-mono text-[11px] font-normal">
                          {c}:write
                        </Badge>
                      ))}
                      {conn.blobs_read && (
                        <Badge variant="secondary" className="font-mono text-[11px] font-normal">
                          blobs:read
                        </Badge>
                      )}
                    </div>
                  </div>
                  <Button type="button" variant="ghost" size="sm" onClick={() => revokeOAuth(conn)}>
                    <Trash2 className="mr-1 size-3.5 text-destructive" />
                    Disconnect
                  </Button>
                </div>
              ))}
            </div>
          )}
        </CardContent>
      </Card>

      {/* Create scoped API client dialog */}
      <Dialog open={createOpen} onOpenChange={setCreateOpen}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>New Scoped API Token</DialogTitle>
            <DialogDescription>
              Choose least-privilege permissions for your external frontend, script, or mobile app.
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-4 py-1">
            <div className="grid gap-3 sm:grid-cols-2">
              <div className="space-y-1.5">
                <Label htmlFor="tok-name">Display name</Label>
                <Input
                  id="tok-name"
                  placeholder="Next.js Frontend"
                  value={displayName}
                  onChange={(e) => {
                    const next = e.target.value;
                    setDisplayName(next);
                    if (!idTouched) setClientId(slugifyClientId(next));
                  }}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="tok-id">Client ID (AEP-122)</Label>
                <Input
                  id="tok-id"
                  placeholder="next-frontend"
                  value={clientId}
                  onChange={(e) => {
                    setIdTouched(true);
                    setClientId(e.target.value);
                  }}
                />
              </div>
            </div>

            <div className="flex flex-col gap-1.5">
              <Label htmlFor="tok-kind">Client kind</Label>
              <Select
                value={clientKind}
                onValueChange={(v) => {
                  const next = v as ClientKind;
                  setClientKind(next);
                  if (next === "agent") {
                    setServiceScopes((prev) => ({ ...prev, "proposals:decide": false }));
                  }
                }}
              >
                <SelectTrigger id="tok-kind" className="w-full text-xs">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectGroup>
                    <SelectItem value="app">App (frontend, script, CLI — actor.is_agent = false)</SelectItem>
                    <SelectItem value="agent">Agent (AI assistant / automation — actor.is_agent = true)</SelectItem>
                  </SelectGroup>
                </SelectContent>
              </Select>
              <p className="text-[11px] text-muted-foreground">
                Controls <code className="font-mono">actor.is_agent</code> in collection CEL policies. MCP requests always evaluate as an agent.
              </p>
            </div>

            <div className="flex flex-col gap-2">
              <Label>Collection permissions</Label>
              <div className="max-h-48 flex flex-col gap-1.5 overflow-y-auto rounded-lg border border-border p-2.5">
                {types.map((t) => (
                  <div key={t.name} className="flex items-center justify-between gap-2 text-xs">
                    <span className="font-mono">{t.name}</span>
                    <Select
                      value={collScopes[t.name] || "none"}
                      onValueChange={(v) =>
                        setCollScopes((prev) => ({
                          ...prev,
                          [t.name]: v as ScopeLevel,
                        }))
                      }
                    >
                      <SelectTrigger size="sm" className="w-36 text-xs">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectGroup>
                          <SelectItem value="none">No access</SelectItem>
                          <SelectItem value="read">Read</SelectItem>
                          <SelectItem value="propose">Read &amp; Propose</SelectItem>
                          <SelectItem value="extend">Extend (ext only)</SelectItem>
                          <SelectItem value="write">Read &amp; Write</SelectItem>
                        </SelectGroup>
                      </SelectContent>
                    </Select>
                  </div>
                ))}
              </div>
            </div>

            <div className="flex flex-col gap-2">
              <Label>Platform services</Label>
              <div className="grid grid-cols-2 gap-2 rounded-lg border border-border p-2.5 text-xs">
                {Object.entries(serviceScopes).map(([scope, checked]) => {
                  const disabled = scope === "proposals:decide" && clientKind === "agent";
                  return (
                    <div key={scope} className="flex items-center gap-2">
                      <Checkbox
                        id={`svc-scope-${scope}`}
                        checked={disabled ? false : checked}
                        disabled={disabled}
                        onCheckedChange={(v) =>
                          setServiceScopes((prev) => ({ ...prev, [scope]: Boolean(v) }))
                        }
                      />
                      <Label
                        htmlFor={`svc-scope-${scope}`}
                        className={`font-mono text-xs font-normal ${disabled ? "cursor-not-allowed text-muted-foreground line-through" : "cursor-pointer"}`}
                      >
                        {scope}
                      </Label>
                    </div>
                  );
                })}
              </div>
            </div>
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setCreateOpen(false)}>
              Cancel
            </Button>
            <Button type="button" disabled={creating} onClick={handleCreate}>
              {creating ? "Creating…" : "Create & issue token"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* One-time token reveal dialog */}
      <Dialog open={Boolean(revealedToken)} onOpenChange={(o) => !o && setRevealedToken(null)}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>Token for {revealedToken?.name}</DialogTitle>
            <DialogDescription>
              Copy this Bearer token now—only its SHA-256 hash is stored on the server.
            </DialogDescription>
          </DialogHeader>
          {revealedToken && (
            <div className="space-y-3 py-1">
              <div className="flex items-center gap-2">
                <Input readOnly value={revealedToken.token} className="font-mono text-xs" />
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => copyText(revealedToken.token)}
                >
                  {copied ? <Check className="mr-1 size-3.5" /> : <Copy className="mr-1 size-3.5" />}
                  {copied ? "Copied" : "Copy"}
                </Button>
              </div>
              <pre className="overflow-x-auto rounded-lg bg-muted p-3 font-mono text-[11px] leading-relaxed text-foreground">
{`import { createClient } from "@myhomestead/sdk";

const client = createClient({
  url: "${origin}",
  token: process.env.HOMESTEAD_TOKEN,
});`}
              </pre>
            </div>
          )}
          <DialogFooter>
            <Button type="button" onClick={() => setRevealedToken(null)}>
              Done
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* 1-click Undo preview dialog */}
      <Dialog open={Boolean(undoPreview)} onOpenChange={(o) => !o && setUndoPreview(null)}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>Undo writes from {undoPreview?.name}?</DialogTitle>
            <DialogDescription>
              Reverts records created, modified, or deleted by <code className="font-mono">apps/{undoPreview?.id}</code> through the append-only change log.
            </DialogDescription>
          </DialogHeader>
          {undoPreview && (
            <div className="rounded-lg border border-border bg-muted/40 p-3 text-sm">
              <div>
                Records to restore: <strong>{undoPreview.report?.restored ?? 0}</strong>
              </div>
              <div>
                Created records to soft-delete: <strong>{undoPreview.report?.deleted ?? 0}</strong>
              </div>
            </div>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setUndoPreview(null)}>
              Cancel
            </Button>
            <Button type="button" variant="destructive" disabled={undoing} onClick={confirmUndo}>
              {undoing ? "Reverting…" : "Undo changes"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

import { useCallback, useEffect, useState, type FormEvent } from "react";
import { KeyRound, Laptop, QrCode as QrIcon, ShieldCheck, ShieldOff, Users } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { title, when } from "@/lib/format";
import { registerPasskey } from "@/lib/webauthn";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { InviteCard } from "../components/InviteCard";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Table, TableBody, TableCell, TableRow } from "@/components/ui/table";
import { Skeleton } from "@/components/ui/skeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";

export function PersonView({ id }: { id: string }) {
  const { me } = useHomestead();
  const [person, setPerson] = useState<any>(null);
  const [devices, setDevices] = useState<any[]>([]);
  const [passkeys, setPasskeys] = useState<any[]>([]);
  const [shares, setShares] = useState<any[]>([]);
  const [groups, setGroups] = useState<any[]>([]);
  const [grants, setGrants] = useState<any[]>([]);
  const [apps, setApps] = useState<any[]>([]);
  const [invite, setInvite] = useState<any>(null);
  const [inviteApp, setInviteApp] = useState("");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [inviteBusy, setInviteBusy] = useState(false);

  // Add grant state
  const [grantApp, setGrantApp] = useState("");
  const [grantTarget, setGrantTarget] = useState("");
  const [grantRole, setGrantRole] = useState("app_access");
  const [grantCaps, setGrantCaps] = useState<Record<string, "inherit" | "allow" | "deny">>({});
  const [grantBusy, setGrantBusy] = useState(false);

  const personPath = `people/${id}`;

  const load = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      const [p, dev, pk, sh, gpRes, grRes, appRes] = await Promise.all([
        api<any>("GET", `people/${id}`),
        api<any>("GET", `people/${id}/devices`),
        api<any>("GET", `people/${id}/passkeys`),
        api<any>("GET", `shares?person=people/${id}`).catch(() => ({ results: [] })),
        api<any>("GET", "groups").catch(() => ({ results: [] })),
        api<any>("GET", "grants").catch(() => ({ results: [] })),
        api<any>("GET", "apps").catch(() => ({ results: [] })),
      ]);
      setPerson(p);
      setDevices(dev?.results || []);
      setPasskeys(pk?.results || []);
      setShares(sh?.results || []);
      setGroups(gpRes?.results || []);
      setGrants(grRes?.results || []);
      setApps(appRes?.results || []);

      try {
        if (sessionStorage.getItem("homestead.justAddedPerson") === id) {
          sessionStorage.removeItem("homestead.justAddedPerson");
          const inv = await api("POST", "invites", { person: `people/${id}` }).catch(() => null);
          if (inv) setInvite(inv);
        }
      } catch {
        // ignore
      }
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setLoading(false);
    }
  }, [id]);

  useEffect(() => {
    load();
  }, [load]);

  if (loading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-8 w-48" />
        <Skeleton className="h-44 w-full rounded-xl" />
      </div>
    );
  }

  if (error || !person) {
    return (
      <div className="space-y-4">
        <PageHeader title="Person not found" backHref="#/people" backLabel="People" />
        <Alert variant="destructive">
          <AlertDescription>{error || "Could not load person."}</AlertDescription>
        </Alert>
      </div>
    );
  }

  const memberOfGroups = groups.filter((g) => Array.isArray(g.members) && g.members.includes(personPath));
  const otherGroups = groups.filter((g) => !Array.isArray(g.members) || !g.members.includes(personPath));
  const myGroupPaths = new Set(memberOfGroups.map((g) => g.path || `groups/${g.id}`));
  const relevantGrants = grants.filter(
    (g) => g.grantee === personPath || myGroupPaths.has(g.grantee),
  );
  const selectedAppObj = apps.find((a) => a.id === grantApp);
  const declaredCaps: any[] = Array.isArray(selectedAppObj?.access?.capabilities)
    ? selectedAppObj.access.capabilities
    : [];
  const declaredRoles: string[] = selectedAppObj?.access?.roles
    ? ["app_access", ...Object.keys(selectedAppObj.access.roles)]
    : ["app_access", "read", "write"];

  const handleCreateGrant = async (e: FormEvent) => {
    e.preventDefault();
    const target = grantTarget.trim() || (grantApp ? `apps/${grantApp}` : "");
    if (!target) {
      toast.error("Choose an app or enter a target path");
      return;
    }
    const capabilities: Record<string, boolean> = {};
    for (const [k, v] of Object.entries(grantCaps)) {
      if (v === "allow") capabilities[k] = true;
      if (v === "deny") capabilities[k] = false;
    }
    setGrantBusy(true);
    try {
      await api("POST", "grants?upsert=true", {
        grantee: personPath,
        target,
        app: grantApp ? `apps/${grantApp}` : undefined,
        role: grantRole,
        capabilities,
      });
      toast.success("Access updated");
      setGrantTarget("");
      setGrantCaps({});
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not save grant");
    } finally {
      setGrantBusy(false);
    }
  };

  return (
    <div className="space-y-6">
      <PageHeader
        backHref="#/people"
        backLabel="People"
        title={
          <span className="flex items-center gap-2.5">
            <span>{person.display_name}</span>
            <Badge variant={person.role === "admin" ? "default" : "secondary"}>{title(person.role)}</Badge>
          </span>
        }
        description={person.email || undefined}
      />

      {/* Invite or add device */}
      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-2 text-base">
            <QrIcon className="size-4 text-primary" />
            Invite or add a device
          </CardTitle>
          <CardDescription>
            Scan the QR code on {person.display_name}'s phone, or send them the link. Pick an app below to invite them directly into that native app.
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-4">
          {apps.length > 0 && (
            <div className="space-y-1.5 max-w-sm">
              <Label htmlFor="invite-app-select">Connect to app (optional)</Label>
              <select
                id="invite-app-select"
                value={inviteApp}
                onChange={(e) => setInviteApp(e.target.value)}
                className="flex h-9 w-full rounded-md border border-input bg-card px-3 py-1 text-sm text-foreground shadow-xs"
              >
                <option value="">General Homestead invite</option>
                {apps.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.display_name} ({a.id})
                  </option>
                ))}
              </select>
            </div>
          )}
          <Button
            disabled={inviteBusy}
            onClick={async () => {
              setInviteBusy(true);
              try {
                const payload: Record<string, any> = { person: personPath };
                if (inviteApp) payload.app = `apps/${inviteApp}`;
                const inv = await api("POST", "invites", payload);
                setInvite(inv);
                toast.success("Invite link created");
              } catch (e: any) {
                toast.error(e?.message || String(e));
              } finally {
                setInviteBusy(false);
              }
            }}
          >
            {inviteBusy ? "Creating invite…" : "Make an invite link & QR code"}
          </Button>
          {invite && <InviteCard invite={invite} recipientName={person.display_name} />}
        </CardContent>
      </Card>

      {/* Groups */}
      <Card>
        <CardHeader className="pb-3">
          <CardTitle className="flex items-center gap-2 text-base">
            <Users className="size-4 text-primary" />
            Groups
          </CardTitle>
        </CardHeader>
        <CardContent className="space-y-3">
          {memberOfGroups.length === 0 ? (
            <p className="text-sm text-muted-foreground">Not in any groups yet.</p>
          ) : (
            <div className="flex flex-wrap gap-2">
              {memberOfGroups.map((g) => (
                <Badge key={g.id} variant="secondary" className="gap-1.5 py-1">
                  <span>{g.display_name}</span>
                  <button
                    type="button"
                    className="text-xs underline-offset-2 hover:underline text-muted-foreground"
                    onClick={async () => {
                      try {
                        await api("POST", `groups/${encodeURIComponent(g.id)}:removeMember`, {
                          person: personPath,
                        });
                        toast.success(`Removed from ${g.display_name}`);
                        await load();
                      } catch (e: any) {
                        toast.error(e?.message || String(e));
                      }
                    }}
                  >
                    Remove
                  </button>
                </Badge>
              ))}
            </div>
          )}
          {otherGroups.length > 0 && (
            <div className="flex flex-wrap items-center gap-2">
              {otherGroups.map((g) => (
                <Button
                  key={g.id}
                  size="sm"
                  variant="outline"
                  onClick={async () => {
                    try {
                      await api("POST", `groups/${encodeURIComponent(g.id)}:addMember`, {
                        person: personPath,
                      });
                      toast.success(`Added to ${g.display_name}`);
                      await load();
                    } catch (e: any) {
                      toast.error(e?.message || String(e));
                    }
                  }}
                >
                  + Add to {g.display_name}
                </Button>
              ))}
            </div>
          )}
        </CardContent>
      </Card>

      {/* App access & grants */}
      <Card>
        <CardHeader className="pb-3">
          <CardTitle className="flex items-center gap-2 text-base">
            <ShieldCheck className="size-4 text-primary" />
            App access &amp; grants
          </CardTitle>
          <CardDescription>
            Per-person app defaults and shared items for {person.display_name} (including access inherited through their groups).
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-4">
          {relevantGrants.length === 0 ? (
            <p className="text-sm text-muted-foreground">No explicit grants yet.</p>
          ) : (
            <Table>
              <TableBody>
                {relevantGrants.map((g) => {
                  const isGroup = g.grantee !== personPath;
                  const groupLabel = isGroup
                    ? groups.find((x) => x.path === g.grantee)?.display_name || g.grantee
                    : null;
                  const capEntries = Object.entries(g.capabilities || {});
                  return (
                    <TableRow key={g.id}>
                      <TableCell>
                        <div className="font-mono text-xs font-medium">{g.target}</div>
                        <div className="flex flex-wrap items-center gap-1.5 mt-1">
                          <Badge variant="secondary">{g.role}</Badge>
                          {groupLabel && <Badge variant="outline">via {groupLabel}</Badge>}
                          {capEntries.map(([k, v]) => (
                            <Badge key={k} variant={v ? "default" : "destructive"} className="text-[11px]">
                              {k}: {v ? "allow" : "block"}
                            </Badge>
                          ))}
                        </div>
                      </TableCell>
                      <TableCell className="text-right">
                        {!isGroup && (
                          <Button
                            size="sm"
                            variant="destructive"
                            onClick={async () => {
                              try {
                                await api("DELETE", `grants/${encodeURIComponent(g.id)}`);
                                toast.success("Grant revoked");
                                await load();
                              } catch (e: any) {
                                toast.error(e?.message || String(e));
                              }
                            }}
                          >
                            Revoke
                          </Button>
                        )}
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          )}

          {apps.length > 0 && (
            <form onSubmit={handleCreateGrant} className="space-y-3 border-t border-border pt-4 max-w-md">
              <div className="text-sm font-medium text-foreground">Set app default or add grant</div>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div className="space-y-1">
                  <Label htmlFor="grant-app">App</Label>
                  <select
                    id="grant-app"
                    value={grantApp}
                    onChange={(e) => {
                      setGrantApp(e.target.value);
                      setGrantRole("app_access");
                      setGrantCaps({});
                    }}
                    className="flex h-9 w-full rounded-md border border-input bg-card px-3 py-1 text-sm text-foreground"
                  >
                    <option value="">Choose an app…</option>
                    {apps.map((a) => (
                      <option key={a.id} value={a.id}>
                        {a.display_name}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="space-y-1">
                  <Label htmlFor="grant-role">Role</Label>
                  <select
                    id="grant-role"
                    value={grantRole}
                    onChange={(e) => setGrantRole(e.target.value)}
                    className="flex h-9 w-full rounded-md border border-input bg-card px-3 py-1 text-sm text-foreground"
                  >
                    {declaredRoles.map((r) => (
                      <option key={r} value={r}>
                        {r}
                      </option>
                    ))}
                  </select>
                </div>
              </div>
              <div className="space-y-1">
                <Label htmlFor="grant-target">Target (leave blank for app-level defaults)</Label>
                <Input
                  id="grant-target"
                  value={grantTarget}
                  onChange={(e) => setGrantTarget(e.target.value)}
                  placeholder={grantApp ? `apps/${grantApp} or albums/al-123` : "albums/al-123"}
                />
              </div>
              {declaredCaps.length > 0 && (
                <div className="space-y-1.5">
                  <Label>Capability overrides</Label>
                  <div className="space-y-1.5">
                    {declaredCaps.map((c: any) => (
                      <div key={c.id} className="flex items-center justify-between gap-2 text-sm">
                        <span>{c.display_name || c.id}</span>
                        <select
                          aria-label={c.display_name || c.id}
                          value={grantCaps[c.id] || "inherit"}
                          onChange={(e) =>
                            setGrantCaps((prev) => ({
                              ...prev,
                              [c.id]: e.target.value as "inherit" | "allow" | "deny",
                            }))
                          }
                          className="h-8 rounded-md border border-input bg-card px-2 text-xs text-foreground"
                        >
                          <option value="inherit">Inherit</option>
                          <option value="allow">Allow</option>
                          <option value="deny">Block</option>
                        </select>
                      </div>
                    ))}
                  </div>
                </div>
              )}
              <Button type="submit" size="sm" disabled={grantBusy || (!grantApp && !grantTarget.trim())}>
                {grantBusy ? "Saving…" : "Save access"}
              </Button>
            </form>
          )}
        </CardContent>
      </Card>

      {/* Signed-in devices */}
      <Card>
        <CardHeader className="pb-3">
          <CardTitle className="flex items-center gap-2 text-base">
            <Laptop className="size-4 text-primary" />
            Signed in on
          </CardTitle>
        </CardHeader>
        <CardContent>
          {devices.length === 0 ? (
            <p className="text-sm text-muted-foreground">No devices yet.</p>
          ) : (
            <Table>
              <TableBody>
                {devices.map((d) => (
                  <TableRow key={d.id}>
                    <TableCell className="font-medium">{d.device_name || title(d.kind)}</TableCell>
                    <TableCell className="text-xs text-muted-foreground">
                      {d.last_used_time ? `Last used ${when(d.last_used_time)}` : ""}
                    </TableCell>
                    <TableCell className="text-right">
                      <Button
                        size="sm"
                        variant="destructive"
                        onClick={async () => {
                          try {
                            await api("DELETE", `people/${id}/devices/${d.id}`);
                            toast.success("Device signed out");
                            await load();
                          } catch (e: any) {
                            toast.error(e?.message || String(e));
                          }
                        }}
                      >
                        Sign out
                      </Button>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </CardContent>
      </Card>

      {/* Passkeys */}
      <Card>
        <CardHeader className="pb-3">
          <CardTitle className="flex items-center gap-2 text-base">
            <KeyRound className="size-4 text-primary" />
            Passkeys
          </CardTitle>
        </CardHeader>
        <CardContent className="space-y-3">
          {passkeys.length === 0 ? (
            <p className="text-sm text-muted-foreground">None.</p>
          ) : (
            <Table>
              <TableBody>
                {passkeys.map((k) => (
                  <TableRow key={k.id}>
                    <TableCell className="font-medium">{k.display_name || "Passkey"}</TableCell>
                    <TableCell className="text-xs text-muted-foreground">{when(k.create_time)}</TableCell>
                    <TableCell className="text-right">
                      <Button
                        size="sm"
                        variant="destructive"
                        onClick={async () => {
                          try {
                            await api("DELETE", `people/${id}/passkeys/${k.id}`);
                            toast.success("Passkey removed");
                            await load();
                          } catch (e: any) {
                            toast.error(e?.message || String(e));
                          }
                        }}
                      >
                        Remove
                      </Button>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}

          {me?.principal === `people/${id}` && (
            <Button
              variant="outline"
              size="sm"
              onClick={async () => {
                try {
                  await registerPasskey(id);
                  toast.success("Passkey added");
                  await load();
                } catch (e: any) {
                  toast.error(e?.message || String(e));
                }
              }}
            >
              Add a passkey on this device
            </Button>
          )}
        </CardContent>
      </Card>

      {/* Shares */}
      {shares.length > 0 && (
        <Card>
          <CardHeader className="pb-3">
            <CardTitle className="text-base">Shared with them</CardTitle>
          </CardHeader>
          <CardContent>
            <ul className="list-disc pl-5 text-sm space-y-1">
              {shares.map((s) => (
                <li key={s.id || s.path}>
                  {s.display_name || s.surface} from {String(s.app || "").replace(/^apps\//, "")}
                </li>
              ))}
            </ul>
          </CardContent>
        </Card>
      )}

      {/* Revoke */}
      <Card className="border-destructive/30">
        <CardHeader className="pb-3">
          <CardTitle className="flex items-center gap-2 text-base text-destructive">
            <ShieldOff className="size-4" />
            Take away access
          </CardTitle>
          <CardDescription>
            Signs them out everywhere and cancels their invites and passkeys.
          </CardDescription>
        </CardHeader>
        <CardContent>
          <Button
            variant="destructive"
            onClick={async () => {
              if (!window.confirm(`Sign ${person.display_name} out everywhere?`)) return;
              try {
                await api("POST", `people/${id}:revokeAllAccess`, {});
                toast.success("Access revoked");
                await load();
              } catch (e: any) {
                toast.error(e?.message || String(e));
              }
            }}
          >
            Take away all access
          </Button>
        </CardContent>
      </Card>
    </div>
  );
}

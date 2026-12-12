import { useCallback, useEffect, useState } from "react";
import { KeyRound, Laptop, QrCode as QrIcon, ShieldOff } from "lucide-react";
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
import { Table, TableBody, TableCell, TableRow } from "@/components/ui/table";
import { Skeleton } from "@/components/ui/skeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";

export function PersonView({ id }: { id: string }) {
  const { me } = useHomestead();
  const [person, setPerson] = useState<any>(null);
  const [devices, setDevices] = useState<any[]>([]);
  const [passkeys, setPasskeys] = useState<any[]>([]);
  const [shares, setShares] = useState<any[]>([]);
  const [invite, setInvite] = useState<any>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [inviteBusy, setInviteBusy] = useState(false);

  const personPath = `people/${id}`;

  const load = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      const [p, dev, pk, sh] = await Promise.all([
        api<any>("GET", `people/${id}`),
        api<any>("GET", `people/${id}/devices`),
        api<any>("GET", `people/${id}/passkeys`),
        api<any>("GET", `shares?person=people/${id}`).catch(() => ({ results: [] })),
      ]);
      setPerson(p);
      setDevices(dev?.results || []);
      setPasskeys(pk?.results || []);
      setShares(sh?.results || []);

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
            Scan the QR code on {person.display_name}'s phone, or send them the link to sign in without a password.
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-4">
          <Button
            disabled={inviteBusy}
            onClick={async () => {
              setInviteBusy(true);
              try {
                const inv = await api("POST", "invites", { person: personPath });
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

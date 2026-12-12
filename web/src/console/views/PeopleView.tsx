import { useCallback, useEffect, useState, type FormEvent } from "react";
import { Copy, Share2, UserPlus } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { idFromName, personInitials, title } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { bestPhoneInvite } from "../components/InviteCard";
import { EmptyState } from "@/components/shared/empty-state";
import { PageHeader } from "@/components/shared/page-header";
import { QrCode } from "@/components/shared/qr-code";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent } from "@/components/ui/card";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Avatar, AvatarFallback } from "@/components/ui/avatar";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

export function PeopleView() {
  const { navigate } = useHomestead();
  const [people, setPeople] = useState<any[]>([]);
  const [loading, setLoading] = useState(true);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [name, setName] = useState("");
  const [role, setRole] = useState("member");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [createdInvite, setCreatedInvite] = useState<{ person: any; invite: any } | null>(null);

  const load = useCallback(async () => {
    try {
      const peopleRes = await api<{ results?: any[] }>("GET", "people?max_page_size=200");
      setPeople(peopleRes.results || []);
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  const openAddDialog = () => {
    setError("");
    setName("");
    setRole("member");
    setCreatedInvite(null);
    setDialogOpen(true);
  };

  useEffect(() => {
    load();
  }, [load]);

  const handleAdd = async (e: FormEvent) => {
    e.preventDefault();
    setError("");
    setBusy(true);
    try {
      const p = await api<any>("POST", `people?id=${encodeURIComponent(idFromName(name))}`, {
        display_name: name.trim(),
        role,
      });
      const inv = await api<any>("POST", "invites", { person: `people/${p.id}` }).catch(() => null);
      toast.success(`${p.display_name} added`);
      await load();
      if (inv) {
        setCreatedInvite({ person: p, invite: inv });
      } else {
        setDialogOpen(false);
        navigate(`#/people/${p.id}`);
      }
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleShare = async (url: string, targetName: string) => {
    if (typeof navigator !== "undefined" && navigator.share) {
      try {
        await navigator.share({ title: `Invite for ${targetName}`, url });
        return;
      } catch {
        // fallback to clipboard
      }
    }
    await navigator.clipboard.writeText(url).catch(() => {});
    toast.success("Invite link copied");
  };

  return (
    <div className="space-y-6">
      <PageHeader
        title="People and sharing"
        description="Manage family members, guests, devices, and invites."
        actions={
          <Button onClick={openAddDialog}>
            <UserPlus className="mr-1.5 size-4" />
            Add &amp; invite
          </Button>
        }
      />

      {loading ? (
        <Skeleton className="h-44 w-full rounded-xl" />
      ) : people.length === 0 ? (
        <EmptyState
          artwork="people"
          title="No one added yet"
          detail="Invite family members or guests so they can open your Homestead on their phones."
          action={
            <Button onClick={openAddDialog}>
              <UserPlus className="mr-1.5 size-4" />
              Add and invite
            </Button>
          }
        />
      ) : (
        <Card>
          <CardContent className="p-0">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Name</TableHead>
                  <TableHead>Role</TableHead>
                  <TableHead>Email</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {people.map((p) => (
                  <TableRow
                    key={p.id}
                    className="cursor-pointer"
                    onClick={() => navigate(`#/people/${p.id}`)}
                  >
                    <TableCell>
                      <div className="flex items-center gap-3">
                        <Avatar className="size-8">
                          <AvatarFallback className="bg-primary/12 text-[13px] font-semibold text-primary">
                            {personInitials(p.display_name || p.id)}
                          </AvatarFallback>
                        </Avatar>
                        <a
                          href={`#/people/${p.id}`}
                          onClick={(e) => e.stopPropagation()}
                          className="font-medium text-foreground hover:text-primary hover:underline"
                        >
                          {p.display_name}
                        </a>
                      </div>
                    </TableCell>
                    <TableCell className="text-sm text-muted-foreground">
                      <span className={p.role === "admin" ? "font-medium text-foreground" : ""}>
                        {p.role === "member" ? "Family member" : title(p.role)}
                      </span>
                    </TableCell>
                    <TableCell className="text-sm text-muted-foreground">{p.email || "—"}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </CardContent>
        </Card>
      )}

      {/* 1-Step Add & Invite Dialog */}
      <Dialog open={dialogOpen} onOpenChange={setDialogOpen}>
        <DialogContent className="sm:max-w-md">
          {createdInvite ? (
            <>
              <DialogHeader>
                <DialogTitle>Invite ready for {createdInvite.person.display_name}</DialogTitle>
                <DialogDescription>
                  Have them scan this QR code on their phone or send them the invite link. No
                  password needed.
                </DialogDescription>
              </DialogHeader>
              {(() => {
                const picked = bestPhoneInvite(createdInvite.invite);
                const url = picked.url || createdInvite.invite?.invite_link || "";
                const svg = picked.svg || createdInvite.invite?.qr_svg || "";
                return (
                  <div className="space-y-4">
                    {svg && (
                      <div className="flex justify-center">
                        <div className="rounded-2xl bg-white p-3 ring-1 ring-border/70">
                          <QrCode svg={svg} className="size-44 border-0 p-0 shadow-none" />
                        </div>
                      </div>
                    )}
                    <div className="flex flex-wrap items-center gap-2">
                      {url && (
                        <>
                          <Button
                            size="sm"
                            variant="outline"
                            onClick={async () => {
                              await navigator.clipboard.writeText(url).catch(() => {});
                              toast.success("Invite link copied");
                            }}
                          >
                            <Copy className="mr-1.5 size-3.5" />
                            Copy link
                          </Button>
                          <Button
                            size="sm"
                            variant="outline"
                            onClick={() => handleShare(url, createdInvite.person.display_name)}
                          >
                            <Share2 className="mr-1.5 size-3.5" />
                            Share
                          </Button>
                        </>
                      )}
                      <Button
                        size="sm"
                        variant="ghost"
                        className="ml-auto"
                        onClick={() => {
                          setDialogOpen(false);
                          navigate(`#/people/${createdInvite.person.id}`);
                        }}
                      >
                        Profile
                      </Button>
                      <Button size="sm" onClick={() => setDialogOpen(false)}>
                        Done
                      </Button>
                    </div>
                  </div>
                );
              })()}
            </>
          ) : (
            <>
              <DialogHeader>
                <DialogTitle>Add &amp; invite someone</DialogTitle>
                <DialogDescription>
                  Add a family member or guest and immediately get a QR code and link for their
                  phone.
                </DialogDescription>
              </DialogHeader>
              <form onSubmit={handleAdd} className="space-y-4">
                <div className="space-y-1.5">
                  <Label htmlFor="person-name">Name</Label>
                  <Input
                    id="person-name"
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                    placeholder="June"
                    required
                    autoFocus
                  />
                </div>

                <div className="space-y-1.5">
                  <Label htmlFor="person-role">They are a</Label>
                  <Select value={role} onValueChange={setRole}>
                    <SelectTrigger id="person-role" className="w-full">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="member">Family member (lives here)</SelectItem>
                      <SelectItem value="guest">Guest (sees only what&apos;s shared)</SelectItem>
                      <SelectItem value="admin">Admin (runs the Homestead)</SelectItem>
                    </SelectContent>
                  </Select>
                </div>

                {error && (
                  <Alert variant="destructive">
                    <AlertDescription>{error}</AlertDescription>
                  </Alert>
                )}

                <div className="flex justify-end gap-2">
                  <Button type="button" variant="outline" onClick={() => setDialogOpen(false)}>
                    Cancel
                  </Button>
                  <Button type="submit" disabled={busy || !name.trim()}>
                    {busy ? "Creating invite…" : "Add & create invite"}
                  </Button>
                </div>
              </form>
            </>
          )}
        </DialogContent>
      </Dialog>
    </div>
  );
}

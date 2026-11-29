import { useCallback, useEffect, useState, type FormEvent } from "react";
import { Plus, Trash2, UserPlus, Users, X } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { idFromName, personInitials, title } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Avatar, AvatarFallback } from "@/components/ui/avatar";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";

export function PeopleView() {
  const { navigate } = useHomestead();
  const [people, setPeople] = useState<any[]>([]);
  const [groups, setGroups] = useState<any[]>([]);
  const [loading, setLoading] = useState(true);
  const [name, setName] = useState("");
  const [role, setRole] = useState("member");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  // Create-group form state
  const [groupName, setGroupName] = useState("");
  const [groupDesc, setGroupDesc] = useState("");
  const [groupMembers, setGroupMembers] = useState<string[]>([]);
  const [groupBusy, setGroupBusy] = useState(false);
  const [addMemberChoice, setAddMemberChoice] = useState<Record<string, string>>({});

  const load = useCallback(async () => {
    try {
      const [peopleRes, groupsRes] = await Promise.all([
        api<{ results?: any[] }>("GET", "people?max_page_size=200"),
        api<{ results?: any[] }>("GET", "groups").catch(() => ({ results: [] })),
      ]);
      setPeople(peopleRes.results || []);
      setGroups(groupsRes.results || []);
    } catch (e: any) {
      setError(e?.message || String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const personName = (path: string) => {
    const pid = path.replace(/^people\//, "");
    const match = people.find((p) => p.id === pid || p.path === path);
    return match?.display_name || pid;
  };

  const handleAdd = async (e: FormEvent) => {
    e.preventDefault();
    setError("");
    setBusy(true);
    try {
      const p = await api<any>("POST", `people?id=${idFromName(name)}`, {
        display_name: name.trim(),
        role,
      });
      try {
        sessionStorage.setItem("homestead.justAddedPerson", p.id);
      } catch {
        // ignore
      }
      toast.success(`${p.display_name} added`);
      navigate(`#/people/${p.id}`);
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleCreateGroup = async (e: FormEvent) => {
    e.preventDefault();
    if (!groupName.trim()) return;
    setGroupBusy(true);
    try {
      await api("POST", "groups", {
        display_name: groupName.trim(),
        description: groupDesc.trim(),
        members: groupMembers,
      });
      toast.success(`Group "${groupName.trim()}" created`);
      setGroupName("");
      setGroupDesc("");
      setGroupMembers([]);
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not create group");
    } finally {
      setGroupBusy(false);
    }
  };

  const handleAddGroupMember = async (groupId: string) => {
    const personPath = addMemberChoice[groupId];
    if (!personPath) return;
    try {
      await api("POST", `groups/${encodeURIComponent(groupId)}:addMember`, {
        person: personPath,
      });
      toast.success("Added to group");
      setAddMemberChoice((prev) => ({ ...prev, [groupId]: "" }));
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not add member");
    }
  };

  const handleRemoveGroupMember = async (groupId: string, personPath: string) => {
    try {
      await api("POST", `groups/${encodeURIComponent(groupId)}:removeMember`, {
        person: personPath,
      });
      toast.success("Removed from group");
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not remove member");
    }
  };

  const handleDeleteGroup = async (group: any) => {
    if (!window.confirm(`Delete group "${group.display_name}"? Any access granted to this group will stop.`)) {
      return;
    }
    try {
      await api("DELETE", `groups/${encodeURIComponent(group.id)}`);
      toast.success(`Deleted "${group.display_name}"`);
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not delete group");
    }
  };

  return (
    <div className="space-y-6">
      <PageHeader
        title="People and sharing"
        description="Manage family members, guests, groups, devices, and invites."
      />

      {loading ? (
        <Skeleton className="h-44 w-full rounded-xl" />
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
                      <div className="flex items-center gap-2.5">
                        <Avatar className="size-7">
                          <AvatarFallback className="bg-primary/12 text-xs font-semibold text-primary">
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
                    <TableCell>
                      <Badge variant={p.role === "admin" ? "default" : "secondary"}>
                        {title(p.role)}
                      </Badge>
                    </TableCell>
                    <TableCell className="text-sm text-muted-foreground">{p.email || "—"}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </CardContent>
        </Card>
      )}

      {/* Groups / Circles */}
      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-2 text-base">
            <Users className="size-4 text-primary" />
            Groups
          </CardTitle>
          <CardDescription>
            Group family members and guests (like &ldquo;Grandparents&rdquo;) so you can share albums or app access with everyone in a circle at once.
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-5">
          {groups.length > 0 ? (
            <div className="space-y-3">
              {groups.map((g) => {
                const members: string[] = Array.isArray(g.members) ? g.members : [];
                const available = people.filter((p) => !members.includes(p.path || `people/${p.id}`));
                return (
                  <div
                    key={g.id}
                    className="rounded-lg border border-border bg-muted/20 p-3.5 space-y-2.5"
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div>
                        <div className="font-medium text-sm text-foreground">{g.display_name}</div>
                        {g.description && (
                          <div className="text-xs text-muted-foreground">{g.description}</div>
                        )}
                      </div>
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        className="text-destructive hover:text-destructive"
                        onClick={() => handleDeleteGroup(g)}
                      >
                        <Trash2 className="size-3.5" />
                      </Button>
                    </div>
                    <div className="flex flex-wrap items-center gap-1.5">
                      {members.length === 0 ? (
                        <span className="text-xs text-muted-foreground">No members yet.</span>
                      ) : (
                        members.map((m) => (
                          <Badge key={m} variant="secondary" className="gap-1 pr-1">
                            <span>{personName(m)}</span>
                            <button
                              type="button"
                              aria-label={`Remove ${personName(m)}`}
                              className="rounded-full p-0.5 hover:bg-muted"
                              onClick={() => handleRemoveGroupMember(g.id, m)}
                            >
                              <X className="size-3" />
                            </button>
                          </Badge>
                        ))
                      )}
                    </div>
                    {available.length > 0 && (
                      <div className="flex flex-wrap items-center gap-2 pt-1">
                        <select
                          aria-label={`Add someone to ${g.display_name}`}
                          value={addMemberChoice[g.id] || ""}
                          onChange={(e) =>
                            setAddMemberChoice((prev) => ({ ...prev, [g.id]: e.target.value }))
                          }
                          className="h-8 rounded-md border border-input bg-card px-2.5 text-xs text-foreground"
                        >
                          <option value="">Add someone…</option>
                          {available.map((p) => (
                            <option key={p.id} value={`people/${p.id}`}>
                              {p.display_name} ({title(p.role)})
                            </option>
                          ))}
                        </select>
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          disabled={!addMemberChoice[g.id]}
                          onClick={() => handleAddGroupMember(g.id)}
                        >
                          <Plus className="mr-1 size-3.5" />
                          Add
                        </Button>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          ) : (
            <p className="text-sm text-muted-foreground">No groups yet.</p>
          )}

          <form onSubmit={handleCreateGroup} className="space-y-3 border-t border-border pt-4 max-w-md">
            <div className="text-sm font-medium text-foreground">Create a group</div>
            <div className="space-y-1.5">
              <Label htmlFor="group-name">Group name</Label>
              <Input
                id="group-name"
                value={groupName}
                onChange={(e) => setGroupName(e.target.value)}
                placeholder="Grandparents"
                required
              />
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="group-desc">Description (optional)</Label>
              <Input
                id="group-desc"
                value={groupDesc}
                onChange={(e) => setGroupDesc(e.target.value)}
                placeholder="Extended family who see kid albums"
              />
            </div>
            {people.length > 0 && (
              <div className="space-y-1.5">
                <Label>Members</Label>
                <div className="flex flex-wrap gap-3">
                  {people.map((p) => {
                    const ppath = `people/${p.id}`;
                    const checked = groupMembers.includes(ppath);
                    return (
                      <label key={p.id} className="flex items-center gap-1.5 text-sm cursor-pointer">
                        <Checkbox
                          checked={checked}
                          onCheckedChange={(v) =>
                            setGroupMembers((prev) =>
                              v ? [...prev, ppath] : prev.filter((x) => x !== ppath),
                            )
                          }
                        />
                        <span>{p.display_name}</span>
                      </label>
                    );
                  })}
                </div>
              </div>
            )}
            <Button type="submit" size="sm" disabled={groupBusy}>
              {groupBusy ? "Creating…" : "Create group"}
            </Button>
          </form>
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-2 text-base">
            <UserPlus className="size-4 text-primary" />
            Add someone
          </CardTitle>
          <CardDescription>
            Add a family member or guest, then share an invite link or QR code for their phone.
          </CardDescription>
        </CardHeader>
        <CardContent>
          <form onSubmit={handleAdd} className="space-y-4 max-w-md">
            <div className="space-y-1.5">
              <Label htmlFor="person-name">Name</Label>
              <Input
                id="person-name"
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder="June"
                required
              />
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="person-role">They are a</Label>
              <select
                id="person-role"
                value={role}
                onChange={(e) => setRole(e.target.value)}
                className="flex h-9 w-full rounded-md border border-input bg-card px-3 py-1 text-sm text-foreground shadow-xs"
              >
                <option value="member">Family member (lives here)</option>
                <option value="guest">Guest (sees only what's shared)</option>
                <option value="admin">Admin (runs the Homestead)</option>
              </select>
            </div>

            {error && (
              <Alert variant="destructive">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}

            <Button type="submit" disabled={busy}>
              {busy ? "Adding…" : "Add"}
            </Button>
          </form>
        </CardContent>
      </Card>
    </div>
  );
}

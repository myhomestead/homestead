import { useEffect, useState, type FormEvent } from "react";
import { UserPlus } from "lucide-react";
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
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";

export function PeopleView() {
  const { navigate } = useHomestead();
  const [people, setPeople] = useState<any[]>([]);
  const [loading, setLoading] = useState(true);
  const [name, setName] = useState("");
  const [role, setRole] = useState("member");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    api<{ results?: any[] }>("GET", "people?max_page_size=200")
      .then((res) => setPeople(res.results || []))
      .catch((e: any) => setError(e?.message || String(e)))
      .finally(() => setLoading(false));
  }, []);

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

  return (
    <div className="space-y-6">
      <PageHeader
        title="People and sharing"
        description="Manage family members, guests, devices, and invites."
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

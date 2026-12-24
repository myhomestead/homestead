import { useCallback, useEffect, useState } from "react";
import {
  BotOff,
  CheckCircle2,
  EyeOff,
  Play,
  Plus,
  Shield,
  ShieldAlert,
  ShieldCheck,
  Trash2,
  UserPlus,
  Users,
  XCircle,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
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
import { Alert, AlertDescription } from "@/components/ui/alert";

interface GroupItem {
  path: string;
  id: string;
  display_name: string;
  description: string;
  create_time: string;
  members?: GroupMemberItem[];
}

interface GroupMemberItem {
  group: string;
  member: string;
  role: "member" | "manager";
  expire_time?: string;
}

interface GrantItem {
  path: string;
  id: string;
  subject: string;
  resource: string;
  verbs: string[];
  effect: "allow" | "require_proposal" | "deny";
  fields?: string[];
  condition?: string;
  granted_by: string;
  expire_time?: string;
  create_time: string;
}

interface ExplainStep {
  layer: string;
  rule: string;
  result: string;
  field?: string;
}

interface ExplainResult {
  decision: "allow" | "require_proposal" | "deny";
  reason?: string;
  sql_pushdown: boolean;
  redacted_fields: string[];
  trace: ExplainStep[];
}

const BUILTIN_GROUPS = new Set(["admins"]);

export function AccessView() {
  const { types } = useHomestead();
  const [loading, setLoading] = useState(true);
  const [groups, setGroups] = useState<GroupItem[]>([]);
  const [grants, setGrants] = useState<GrantItem[]>([]);
  const [users, setUsers] = useState<any[]>([]);
  const [apps, setApps] = useState<any[]>([]);

  // Create group state
  const [newGroupId, setNewGroupId] = useState("");
  const [newGroupName, setNewGroupName] = useState("");
  const [newGroupDesc, setNewGroupDesc] = useState("");
  const [addingMemberFor, setAddingMemberFor] = useState<string | null>(null);
  const [memberSubject, setMemberSubject] = useState("");
  const [memberRole, setMemberRole] = useState<"member" | "manager">("member");

  // Create grant state
  const [grantSubject, setGrantSubject] = useState("*");
  const [grantResource, setGrantResource] = useState("");
  const [grantVerbs, setGrantVerbs] = useState("read");
  const [grantEffect, setGrantEffect] = useState<"allow" | "require_proposal" | "deny">("allow");
  const [grantFields, setGrantFields] = useState("");
  const [grantCondition, setGrantCondition] = useState("");
  const [grantExpire, setGrantExpire] = useState("");

  // Policy Simulator state
  const [simActor, setSimActor] = useState("");
  const [simVerb, setSimVerb] = useState<"read" | "create" | "update" | "extend" | "delete">("read");
  const [simResource, setSimResource] = useState("");
  const [simInput, setSimInput] = useState("");
  const [simRunning, setSimRunning] = useState(false);
  const [simResult, setSimResult] = useState<ExplainResult | null>(null);
  const [simError, setSimError] = useState("");

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const [gRes, grRes, uRes, suRes, aRes] = await Promise.all([
        api<any>("GET", "groups").catch(() => ({ results: [] })),
        api<any>("GET", "grants").catch(() => ({ results: [] })),
        api<any>("GET", "users?max_page_size=200").catch(() => ({ results: [] })),
        api<any>("GET", "superusers").catch(() => ({ results: [] })),
        api<any>("GET", "apps").catch(() => ({ results: [] })),
      ]);
      const baseGroups: GroupItem[] = gRes?.results || [];
      const detailed = await Promise.all(
        baseGroups.map(async (g) => {
          const d = await api<any>("GET", `groups/${encodeURIComponent(g.id)}`).catch(() => g);
          return { ...g, members: d?.members || [] };
        }),
      );
      setGroups(detailed);
      setGrants(grRes?.results || []);
      const accountsList = [...(suRes?.results || []), ...(uRes?.results || [])];
      const appsList = aRes?.results || [];
      setUsers(accountsList);
      setApps(appsList);
      setSimActor((prev) => prev || accountsList[0]?.path || appsList[0]?.path || "");
      setSimResource((prev) => prev || (accountsList[0]?.path ? accountsList[0].path : types[0]?.name || ""));
    } finally {
      setLoading(false);
    }
  }, [types]);

  useEffect(() => {
    load();
  }, [load]);

  const handleCreateGroup = async () => {
    const display_name = newGroupName.trim();
    if (!display_name) {
      toast.error("Group name is required");
      return;
    }
    try {
      const id = newGroupId.trim().toLowerCase() || undefined;
      await api("POST", "groups", { id, display_name, description: newGroupDesc.trim() });
      toast.success(`Created group "${display_name}"`);
      setNewGroupId("");
      setNewGroupName("");
      setNewGroupDesc("");
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not create group");
    }
  };

  const handleAddMember = async (groupId: string) => {
    const member = memberSubject.trim();
    if (!member) {
      toast.error("Enter a subject such as users/sam, apps/helper, or groups/admins");
      return;
    }
    try {
      await api("POST", `groups/${encodeURIComponent(groupId)}/members`, {
        member,
        role: memberRole,
      });
      toast.success(`Added ${member} to groups/${groupId}`);
      setMemberSubject("");
      setAddingMemberFor(null);
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not add member");
    }
  };

  const handleRemoveMember = async (groupId: string, member: string) => {
    try {
      await api("DELETE", `groups/${encodeURIComponent(groupId)}/members/${member}`);
      toast.success(`Removed ${member}`);
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not remove member");
    }
  };

  const handleDeleteGroup = async (groupId: string) => {
    if (!window.confirm(`Delete groups/${groupId}?`)) return;
    try {
      await api("DELETE", `groups/${encodeURIComponent(groupId)}`);
      toast.success(`Deleted groups/${groupId}`);
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not delete group");
    }
  };

  const handleCreateGrant = async () => {
    if (!grantSubject.trim() || !grantResource.trim()) {
      toast.error("Subject and resource are required");
      return;
    }
    const verbs = grantVerbs
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    const fields = grantFields
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    try {
      await api("POST", "grants", {
        subject: grantSubject.trim(),
        resource: grantResource.trim(),
        verbs: verbs.length > 0 ? verbs : ["read"],
        effect: grantEffect,
        fields: fields.length > 0 ? fields : undefined,
        condition: grantCondition.trim() || undefined,
        expire_time: grantExpire.trim() || undefined,
      });
      toast.success("Grant created");
      setGrantResource("");
      setGrantFields("");
      setGrantCondition("");
      setGrantExpire("");
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not create grant");
    }
  };

  const handleRevokeGrant = async (id: string) => {
    try {
      await api("DELETE", `grants/${encodeURIComponent(id)}`);
      toast.success("Grant revoked");
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not revoke grant");
    }
  };

  const runSimulator = async () => {
    if (!simActor.trim() || !simResource.trim()) {
      setSimError("Choose an actor and resource to simulate.");
      return;
    }
    setSimRunning(true);
    setSimError("");
    setSimResult(null);
    try {
      let parsedInput: Record<string, unknown> | undefined;
      if (simInput.trim()) {
        parsedInput = JSON.parse(simInput);
      }
      const res = await api<ExplainResult>("POST", "policies:explain", {
        actor: simActor.trim(),
        verb: simVerb,
        resource: simResource.trim(),
        input: parsedInput,
      });
      setSimResult(res);
    } catch (e: any) {
      setSimError(e?.message || "Simulation failed");
    } finally {
      setSimRunning(false);
    }
  };

  const actorOptions = [
    ...users.map((p) => ({ value: p.path, label: `${p.display_name || p.email || p.id} (${p.path})` })),
    ...apps.map((a) => ({ value: a.path, label: `${a.display_name || a.id} (${a.path})` })),
  ];

  const subjectSuggestions = [
    ...users.map((p) => p.path),
    ...groups.map((g) => g.path),
    ...apps.map((a) => a.path),
    "*",
  ];

  return (
    <div className="space-y-6">
      <PageHeader
        title="Access & Policy"
        description="Manage access and test your policies."
      />

      {loading ? (
        <div className="space-y-3">
          <Skeleton className="h-10 w-72" />
          <Skeleton className="h-44 w-full rounded-xl" />
        </div>
      ) : (
        <Tabs defaultValue="groups" className="space-y-4">
          <TabsList>
            <TabsTrigger value="groups" className="gap-1.5">
              <Users className="size-3.5" />
              Groups ({groups.length})
            </TabsTrigger>
            <TabsTrigger value="grants" className="gap-1.5">
              <Shield className="size-3.5" />
              Grants ({grants.length})
            </TabsTrigger>
            <TabsTrigger value="simulator" className="gap-1.5">
              <Play className="size-3.5" />
              Policy Simulator
            </TabsTrigger>
          </TabsList>

          {/* GROUPS TAB */}
          <TabsContent value="groups" className="space-y-4">
            <Card>
              <CardHeader className="pb-3">
                <CardTitle className="text-base">Create a group</CardTitle>
                <CardDescription>
                  Group users, apps, and other groups for access rules.
                </CardDescription>
              </CardHeader>
              <CardContent className="grid gap-3 sm:grid-cols-4">
                <div className="space-y-1">
                  <Label htmlFor="grp-id" className="text-xs">
                    ID (optional)
                  </Label>
                  <Input
                    id="grp-id"
                    placeholder="kids"
                    value={newGroupId}
                    onChange={(e) => setNewGroupId(e.target.value)}
                    className="h-9 font-mono text-xs"
                  />
                </div>
                <div className="space-y-1">
                  <Label htmlFor="grp-name" className="text-xs">
                    Display name
                  </Label>
                  <Input
                    id="grp-name"
                    placeholder="Reviewers"
                    value={newGroupName}
                    onChange={(e) => setNewGroupName(e.target.value)}
                    className="h-9 text-sm"
                  />
                </div>
                <div className="space-y-1">
                  <Label htmlFor="grp-desc" className="text-xs">
                    Description
                  </Label>
                  <Input
                    id="grp-desc"
                    placeholder="Can review and approve agent proposals"
                    value={newGroupDesc}
                    onChange={(e) => setNewGroupDesc(e.target.value)}
                    className="h-9 text-sm"
                  />
                </div>
                <div className="flex items-end">
                  <Button type="button" onClick={handleCreateGroup} className="h-9 w-full">
                    <Plus className="mr-1.5 size-4" />
                    Create group
                  </Button>
                </div>
              </CardContent>
            </Card>

            <div className="grid gap-4 md:grid-cols-2">
              {groups.map((g) => (
                <Card key={g.id}>
                  <CardHeader className="flex flex-row items-start justify-between gap-2 pb-2">
                    <div className="min-w-0">
                      <CardTitle className="flex items-center gap-2 text-base">
                        <span>{g.display_name}</span>
                        <Badge variant="outline" className="font-mono text-[11px]">
                          {g.path}
                        </Badge>
                      </CardTitle>
                      {g.description && <CardDescription className="mt-0.5">{g.description}</CardDescription>}
                    </div>
                    <div className="flex items-center gap-1">
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        className="h-7 px-2 text-xs"
                        onClick={() => {
                          setAddingMemberFor(addingMemberFor === g.id ? null : g.id);
                          setMemberSubject("");
                        }}
                      >
                        <UserPlus className="mr-1 size-3.5" />
                        Add
                      </Button>
                      {!BUILTIN_GROUPS.has(g.id) && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="size-7 text-muted-foreground hover:text-destructive"
                          onClick={() => handleDeleteGroup(g.id)}
                          aria-label={`Delete ${g.path}`}
                        >
                          <Trash2 className="size-3.5" />
                        </Button>
                      )}
                    </div>
                  </CardHeader>
                  <CardContent className="space-y-3">
                    {addingMemberFor === g.id && (
                      <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border bg-muted/40 p-2.5">
                        <Input
                          list="subject-suggestions"
                          placeholder="users/sam, apps/bot, or groups/..."
                          value={memberSubject}
                          onChange={(e) => setMemberSubject(e.target.value)}
                          className="h-8 flex-1 min-w-40 font-mono text-xs"
                        />
                        <Select
                          value={memberRole}
                          onValueChange={(v) => setMemberRole(v as "member" | "manager")}
                        >
                          <SelectTrigger size="sm" className="w-28 text-xs">
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            <SelectGroup>
                              <SelectItem value="member">member</SelectItem>
                              <SelectItem value="manager">manager</SelectItem>
                            </SelectGroup>
                          </SelectContent>
                        </Select>
                        <Button type="button" size="sm" className="h-8" onClick={() => handleAddMember(g.id)}>
                          Save
                        </Button>
                      </div>
                    )}
                    <div className="flex flex-wrap gap-1.5">
                      {(g.members || []).length === 0 ? (
                        <span className="text-xs text-muted-foreground">No direct members</span>
                      ) : (
                        (g.members || []).map((m) => (
                          <Badge
                            key={m.member}
                            variant="secondary"
                            className="flex items-center gap-1.5 py-1 pl-2 pr-1 font-mono text-xs"
                          >
                            <span>{m.member}</span>
                            {m.role === "manager" && (
                              <span className="rounded bg-primary/15 px-1 text-[10px] font-sans text-primary">
                                mgr
                              </span>
                            )}
                            <button
                              type="button"
                              onClick={() => handleRemoveMember(g.id, m.member)}
                              className="rounded p-0.5 text-muted-foreground hover:bg-muted hover:text-destructive"
                              aria-label={`Remove ${m.member}`}
                            >
                              ×
                            </button>
                          </Badge>
                        ))
                      )}
                    </div>
                  </CardContent>
                </Card>
              ))}
            </div>
          </TabsContent>

          {/* GRANTS TAB */}
          <TabsContent value="grants" className="space-y-4">
            <Card>
              <CardHeader className="pb-3">
                <CardTitle className="text-base">Create a grant</CardTitle>
                <CardDescription>
                  Control access to collections, records, and fields.
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-3">
                <div className="flex flex-wrap gap-1.5">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="h-7 text-xs"
                    onClick={() => {
                      setGrantSubject("*");
                      setGrantVerbs("*");
                      setGrantEffect("deny");
                      setGrantCondition("actor.is_agent");
                    }}
                  >
                    <BotOff className="mr-1.5 size-3.5" />
                    Preset: Hide from AI assistants
                  </Button>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="h-7 text-xs"
                    onClick={() => {
                      setGrantVerbs("read");
                      setGrantEffect("allow");
                      setGrantCondition("");
                    }}
                  >
                    Preset: Read-only share
                  </Button>
                </div>
                <div className="grid gap-3 sm:grid-cols-3">
                  <div className="space-y-1">
                    <Label htmlFor="gr-subject" className="text-xs">
                      Subject
                    </Label>
                    <Input
                      id="gr-subject"
                      list="subject-suggestions"
                      placeholder="users/sam, groups/kids, or *"
                      value={grantSubject}
                      onChange={(e) => setGrantSubject(e.target.value)}
                      className="h-9 font-mono text-xs"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="gr-resource" className="text-xs">
                      Resource
                    </Label>
                    <Input
                      id="gr-resource"
                      placeholder="notes/nt123, documents, or *"
                      value={grantResource}
                      onChange={(e) => setGrantResource(e.target.value)}
                      className="h-9 font-mono text-xs"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="gr-effect" className="text-xs">
                      Effect
                    </Label>
                    <Select
                      value={grantEffect}
                      onValueChange={(v) => setGrantEffect(v as any)}
                    >
                      <SelectTrigger id="gr-effect" className="w-full text-xs">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectGroup>
                          <SelectItem value="allow">allow</SelectItem>
                          <SelectItem value="require_proposal">require_proposal</SelectItem>
                          <SelectItem value="deny">deny (explicit forbid)</SelectItem>
                        </SelectGroup>
                      </SelectContent>
                    </Select>
                  </div>
                </div>
                <div className="grid gap-3 sm:grid-cols-4">
                  <div className="space-y-1">
                    <Label htmlFor="gr-verbs" className="text-xs">
                      Verbs (comma-separated)
                    </Label>
                    <Input
                      id="gr-verbs"
                      placeholder="read, update or *"
                      value={grantVerbs}
                      onChange={(e) => setGrantVerbs(e.target.value)}
                      className="h-9 font-mono text-xs"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="gr-fields" className="text-xs">
                      Fields mask (optional)
                    </Label>
                    <Input
                      id="gr-fields"
                      placeholder="title, summary"
                      value={grantFields}
                      onChange={(e) => setGrantFields(e.target.value)}
                      className="h-9 font-mono text-xs"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="gr-cond" className="text-xs">
                      CEL condition (optional)
                    </Label>
                    <Input
                      id="gr-cond"
                      placeholder="actor.is_agent"
                      value={grantCondition}
                      onChange={(e) => setGrantCondition(e.target.value)}
                      className="h-9 font-mono text-xs"
                    />
                  </div>
                  <div className="flex items-end">
                    <Button type="button" onClick={handleCreateGrant} className="h-9 w-full">
                      <Plus className="mr-1.5 size-4" />
                      Create grant
                    </Button>
                  </div>
                </div>
              </CardContent>
            </Card>

            <Card>
              <CardHeader className="pb-2">
                <CardTitle className="text-base">Active grants</CardTitle>
              </CardHeader>
              <CardContent className="divide-y divide-border py-1">
                {grants.length === 0 ? (
                  <p className="py-6 text-center text-sm text-muted-foreground">No active grants yet.</p>
                ) : (
                  grants.map((gr) => (
                    <div key={gr.id} className="flex flex-wrap items-center justify-between gap-3 py-3 text-sm">
                      <div className="space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <Badge
                            variant={
                              gr.effect === "deny"
                                ? "destructive"
                                : gr.effect === "require_proposal"
                                  ? "secondary"
                                  : "default"
                            }
                            className="text-[11px]"
                          >
                            {gr.effect}
                          </Badge>
                          <span className="font-mono text-xs font-medium">{gr.subject}</span>
                          <span className="text-xs text-muted-foreground">→</span>
                          <span className="font-mono text-xs font-medium">{gr.resource}</span>
                          <Badge variant="outline" className="font-mono text-[11px]">
                            {gr.verbs.join(", ")}
                          </Badge>
                          {gr.fields && gr.fields.length > 0 && (
                            <Badge variant="outline" className="font-mono text-[11px]">
                              fields: {gr.fields.join(", ")}
                            </Badge>
                          )}
                        </div>
                        <div className="flex flex-wrap gap-3 text-xs text-muted-foreground">
                          {gr.condition && (
                            <span>
                              when <code className="font-mono text-foreground">{gr.condition}</code>
                            </span>
                          )}
                          <span>granted by {gr.granted_by}</span>
                          {gr.expire_time && <span>expires {when(gr.expire_time)}</span>}
                        </div>
                      </div>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="text-muted-foreground hover:text-destructive"
                        onClick={() => handleRevokeGrant(gr.id)}
                      >
                        <Trash2 className="mr-1 size-3.5" />
                        Revoke
                      </Button>
                    </div>
                  ))
                )}
              </CardContent>
            </Card>
          </TabsContent>

          {/* POLICY SIMULATOR TAB */}
          <TabsContent value="simulator" className="space-y-4">
            <Card>
              <CardHeader className="pb-3">
                <CardTitle className="text-base">Interactive Policy Simulator</CardTitle>
                <CardDescription>
                  Test access rules without changing data.
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-3">
                <div className="grid gap-3 sm:grid-cols-3">
                  <div className="space-y-1">
                    <Label htmlFor="sim-actor" className="text-xs">
                      Actor (person, app/agent, or apps/id@person)
                    </Label>
                    <Input
                      id="sim-actor"
                      list="actor-suggestions"
                      placeholder="users/sam or apps/claude"
                      value={simActor}
                      onChange={(e) => setSimActor(e.target.value)}
                      className="h-9 font-mono text-xs"
                    />
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="sim-verb" className="text-xs">
                      Verb
                    </Label>
                    <Select
                      value={simVerb}
                      onValueChange={(v) => setSimVerb(v as any)}
                    >
                      <SelectTrigger id="sim-verb" className="w-full text-xs">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectGroup>
                          <SelectItem value="read">read</SelectItem>
                          <SelectItem value="create">create</SelectItem>
                          <SelectItem value="update">update</SelectItem>
                          <SelectItem value="extend">extend</SelectItem>
                          <SelectItem value="delete">delete</SelectItem>
                        </SelectGroup>
                      </SelectContent>
                    </Select>
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="sim-resource" className="text-xs">
                      Resource path or collection
                    </Label>
                    <Input
                      id="sim-resource"
                      placeholder="notes/nt123 or notes"
                      value={simResource}
                      onChange={(e) => setSimResource(e.target.value)}
                      className="h-9 font-mono text-xs"
                    />
                  </div>
                </div>
                {(simVerb === "create" || simVerb === "update" || simVerb === "extend") && (
                  <div className="space-y-1">
                    <Label htmlFor="sim-input" className="text-xs">
                      Proposed JSON payload (optional — tests next.* and field policies)
                    </Label>
                    <Input
                      id="sim-input"
                      placeholder='{"owner": "users/sam", "status": "approved"}'
                      value={simInput}
                      onChange={(e) => setSimInput(e.target.value)}
                      className="h-9 font-mono text-xs"
                    />
                  </div>
                )}
                <Button type="button" disabled={simRunning} onClick={runSimulator}>
                  <Play className="mr-1.5 size-4" />
                  {simRunning ? "Simulating…" : "Explain decision"}
                </Button>
                {simError && (
                  <Alert variant="destructive">
                    <AlertDescription>{simError}</AlertDescription>
                  </Alert>
                )}
              </CardContent>
            </Card>

            {simResult && (
              <Card>
                <CardHeader className="pb-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <CardTitle className="flex items-center gap-2 text-base">
                      {simResult.decision === "allow" ? (
                        <CheckCircle2 className="size-5 text-ok" />
                      ) : simResult.decision === "require_proposal" ? (
                        <ShieldAlert className="size-5 text-amber-600" />
                      ) : (
                        <XCircle className="size-5 text-destructive" />
                      )}
                      <span className="uppercase tracking-wide">{simResult.decision.replace("_", " ")}</span>
                    </CardTitle>
                    <Badge variant={simResult.sql_pushdown ? "secondary" : "outline"} className="text-xs">
                      <ShieldCheck className="mr-1 size-3.5" />
                      {simResult.sql_pushdown ? "Indexed SQL pushdown" : "Per-row policy scan"}
                    </Badge>
                  </div>
                  {simResult.reason && <CardDescription>{simResult.reason}</CardDescription>}
                </CardHeader>
                <CardContent className="space-y-4">
                  {simResult.redacted_fields.length > 0 && (
                    <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border bg-muted/40 px-3 py-2 text-xs">
                      <EyeOff className="size-3.5 text-muted-foreground" />
                      <span className="font-medium text-muted-foreground">Redacted fields:</span>
                      {simResult.redacted_fields.map((f) => (
                        <Badge key={f} variant="outline" className="font-mono text-[11px]">
                          {f}
                        </Badge>
                      ))}
                    </div>
                  )}
                  <div className="space-y-1.5">
                    <div className="text-xs font-medium uppercase tracking-wider text-muted-foreground">
                      Evaluation trace
                    </div>
                    <div className="divide-y divide-border rounded-lg border border-border">
                      {simResult.trace.map((step, idx) => (
                        <div key={idx} className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-xs">
                          <div className="flex flex-wrap items-center gap-2">
                            <Badge variant="outline" className="font-mono text-[11px]">
                              {step.layer}
                            </Badge>
                            {step.field && (
                              <Badge variant="secondary" className="font-mono text-[11px]">
                                field:{step.field}
                              </Badge>
                            )}
                            <code className="font-mono text-foreground">{step.rule}</code>
                          </div>
                          <Badge
                            variant={
                              step.result === "deny"
                                ? "destructive"
                                : step.result === "require_proposal"
                                  ? "secondary"
                                  : "default"
                            }
                            className="text-[11px]"
                          >
                            {step.result}
                          </Badge>
                        </div>
                      ))}
                    </div>
                  </div>
                </CardContent>
              </Card>
            )}
          </TabsContent>
        </Tabs>
      )}

      <datalist id="subject-suggestions">
        {subjectSuggestions.map((s) => (
          <option key={s} value={s} />
        ))}
      </datalist>
      <datalist id="actor-suggestions">
        {actorOptions.map((o) => (
          <option key={o.value} value={o.value}>
            {o.label}
          </option>
        ))}
      </datalist>
    </div>
  );
}

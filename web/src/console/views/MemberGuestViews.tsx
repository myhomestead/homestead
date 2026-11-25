import { useCallback, useEffect, useState } from "react";
import { Copy, ExternalLink, KeyRound, LogOut, Smartphone, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when } from "@/lib/format";
import { homesteadTitle } from "@/lib/theme";
import { registerPasskey } from "@/lib/webauthn";
import { useHomestead } from "../context/HomesteadContext";
import { PwaInstallBanner } from "../components/PwaInstallBanner";
import { promptForAgentTask } from "../components/WishForAppCard";
import { QrCode } from "@/components/shared/qr-code";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Table, TableBody, TableCell, TableRow } from "@/components/ui/table";

function appIconGlyph(app: any): string {
  const name = (app && (app.display_name || app.id)) || "A";
  const key = String(app && app.id ? app.id : name).toLowerCase();
  if (key.includes("grocer")) return "🛒";
  if (key.includes("receipt")) return "🧾";
  if (key.includes("doc")) return "📄";
  if (key.includes("photo")) return "🖼️";
  if (key.includes("chore")) return "✅";
  if (key.includes("recipe") || key.includes("meal")) return "🍳";
  if (key.includes("cal") || key.includes("event")) return "📅";
  return name.trim().slice(0, 1).toUpperCase();
}

function AppLauncherGrid({ apps }: { apps: any[] }) {
  const openable = (apps || []).filter((a) => a.has_pages && a.url);
  return (
    <div className="grid gap-4 sm:grid-cols-2">
      {openable.map((a) => (
        <Card key={a.id} className="flex flex-col justify-between">
          <CardContent className="flex flex-1 flex-col justify-between gap-4 pt-5">
            <div className="flex items-start gap-3">
              <span
                aria-hidden="true"
                className="flex size-10 shrink-0 items-center justify-center rounded-xl bg-accent text-lg font-semibold text-primary"
              >
                {appIconGlyph(a)}
              </span>
              <div className="min-w-0">
                <div className="font-semibold text-foreground">{a.display_name}</div>
                {a.description && (
                  <p className="mt-0.5 text-xs text-muted-foreground">{a.description}</p>
                )}
              </div>
            </div>
            <div>
              <Button asChild size="sm">
                <a href={a.url} target="_blank" rel="noopener noreferrer">
                  Open
                  <ExternalLink className="ml-1.5 size-3.5" />
                </a>
              </Button>
            </div>
          </CardContent>
        </Card>
      ))}
    </div>
  );
}

function SharesGrid({ shares }: { shares: any[] }) {
  return (
    <div className="grid gap-4 sm:grid-cols-2">
      {(shares || []).map((s, idx) => (
        <Card key={s.path || idx} className="flex flex-col justify-between">
          <CardContent className="flex flex-1 flex-col justify-between gap-4 pt-5">
            <div>
              <div className="font-semibold text-foreground">{s.display_name || s.surface}</div>
              <p className="mt-0.5 text-xs text-muted-foreground">
                From {s.app_display_name || String(s.app || "").replace("apps/", "")}
                {s.update_time ? ` · Updated ${when(s.update_time)}` : ""}
              </p>
            </div>
            <div>
              <Button asChild size="sm">
                <a href={`v1/${s.path}:open`} target="_blank" rel="noopener noreferrer">
                  Open
                  <ExternalLink className="ml-1.5 size-3.5" />
                </a>
              </Button>
            </div>
          </CardContent>
        </Card>
      ))}
    </div>
  );
}

function MemberAskAssistantCard() {
  const [kind, setKind] = useState("build_app");
  const [taskTitle, setTaskTitle] = useState("");
  const [detail, setDetail] = useState("");
  const [saving, setSaving] = useState(false);
  const [created, setCreated] = useState<any>(null);

  const handleSubmit = async () => {
    const trimmed = taskTitle.trim();
    if (!trimmed) {
      toast.error("Type a short request first.");
      return;
    }
    setSaving(true);
    try {
      const res = await api("POST", "agent-tasks", {
        kind,
        title: trimmed,
        detail: detail.trim(),
        context: {},
      });
      setTaskTitle("");
      setDetail("");
      setCreated(res);
      toast.success(`Added "${res.title}" to your assistant's task queue.`);
    } catch (err: any) {
      toast.error(err?.message || "Could not add task");
    } finally {
      setSaving(false);
    }
  };

  const handleCopyPrompt = async (task: any) => {
    const text = promptForAgentTask(task);
    try {
      await navigator.clipboard.writeText(text);
      toast.success("Prompt copied to clipboard");
    } catch {
      window.prompt("Copy this:", text);
    }
  };

  return (
    <Card>
      <CardHeader className="pb-3">
        <CardDescription>
          Describe what you want in plain English, then run it with Codex or Gemini CLI on this
          computer, or copy the prompt into Claude, ChatGPT, Gemini, or Cursor.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-4">
        <div className="grid gap-3 sm:grid-cols-2">
          <div className="space-y-1.5">
            <Label htmlFor="member-task-kind">What would you like help with?</Label>
            <Select value={kind} onValueChange={setKind}>
              <SelectTrigger id="member-task-kind" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="build_app">Build a new app</SelectItem>
                <SelectItem value="change_app">Change an existing app</SelectItem>
                <SelectItem value="remix_app">Remix an app</SelectItem>
                <SelectItem value="mesh_schemas">Connect two apps together</SelectItem>
                <SelectItem value="custom">Something else</SelectItem>
              </SelectContent>
            </Select>
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="member-task-title">Request</Label>
            <Input
              id="member-task-title"
              value={taskTitle}
              onChange={(e) => setTaskTitle(e.target.value)}
              placeholder='e.g. "Build a family recipe book" or "Connect MealPlanner to GroceryGo"'
            />
          </div>
        </div>
        <div className="space-y-1.5">
          <Label htmlFor="member-task-detail">Extra details (optional)</Label>
          <Textarea
            id="member-task-detail"
            value={detail}
            onChange={(e) => setDetail(e.target.value)}
            placeholder="Optional details (what fields, pages, or connections you want)…"
            rows={3}
          />
        </div>
        <div>
          <Button type="button" disabled={saving} onClick={handleSubmit}>
            {saving ? "Adding…" : "Add task"}
          </Button>
        </div>

        {created && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-primary/25 bg-accent/50 px-3 py-2.5 text-sm">
            <span>Added &ldquo;{created.title}&rdquo; to your assistant&apos;s task queue.</span>
            <Button
              type="button"
              size="sm"
              variant="outline"
              onClick={() => handleCopyPrompt(created)}
            >
              <Copy className="mr-1.5 size-3.5" />
              Copy prompt (Claude / MCP)
            </Button>
          </div>
        )}
      </CardContent>
    </Card>
  );
}

export function PhoneCard() {
  const [connectCode, setConnectCode] = useState<any>(null);
  const [loaded, setLoaded] = useState(false);

  useEffect(() => {
    let cancelled = false;
    api("GET", "homestead:connectCode")
      .then((c) => {
        if (!cancelled) setConnectCode(c);
      })
      .catch(() => {
        if (!cancelled) setConnectCode(null);
      })
      .finally(() => {
        if (!cancelled) setLoaded(true);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  if (!loaded || !connectCode) return null;

  if (!connectCode.phones_can_reach) {
    if (connectCode.lan_url && connectCode.lan_svg) {
      return (
        <Card>
          <CardHeader className="pb-3">
            <CardTitle className="flex items-center gap-2 text-base">
              <Smartphone className="size-4 text-primary" />
              Connect on home Wi-Fi
            </CardTitle>
          </CardHeader>
          <CardContent className="space-y-3">
            <p className="text-sm text-foreground">
              On the same home Wi-Fi, scan this code on your phone or open:
            </p>
            <QrCode svg={connectCode.lan_svg} className="size-56" />
            <pre className="overflow-x-auto rounded-lg border border-border bg-muted/50 px-3 py-2 font-mono text-xs text-foreground">
              {connectCode.lan_url}
            </pre>
            <p className="text-xs text-muted-foreground">
              Want to reach your Homestead away from home too? An admin can turn on a front door or
              Tailscale.
            </p>
          </CardContent>
        </Card>
      );
    }
    return (
      <Card>
        <CardHeader className="pb-3">
          <CardTitle className="flex items-center gap-2 text-base">
            <Smartphone className="size-4 text-primary" />
            Connect a phone app
          </CardTitle>
        </CardHeader>
        <CardContent>
          <p className="text-sm text-muted-foreground">
            Phones reach your Homestead on home Wi-Fi or through its front door. Once an admin turns
            one on, the code to scan shows here.
          </p>
        </CardContent>
      </Card>
    );
  }

  return (
    <Card>
      <CardHeader className="pb-3">
        <CardTitle className="flex items-center gap-2 text-base">
          <Smartphone className="size-4 text-primary" />
          Connect a phone app
        </CardTitle>
      </CardHeader>
      <CardContent className="space-y-3">
        <p className="text-sm text-foreground">
          In an app that works with Homestead, choose to connect, then scan this or type the
          address:
        </p>
        {connectCode.svg && <QrCode svg={connectCode.svg} className="size-56" />}
        <pre className="overflow-x-auto rounded-lg border border-border bg-muted/50 px-3 py-2 font-mono text-xs text-foreground">
          {connectCode.url}
        </pre>
      </CardContent>
    </Card>
  );
}

function NarrowHomeHeader() {
  const { homestead, me, signOut } = useHomestead();
  const [passkeyMsg, setPasskeyMsg] = useState("");
  const [addingPasskey, setAddingPasskey] = useState(false);

  const personId = String(me?.principal || "").replace("people/", "");
  const who = me?.display_name || personId;
  const passkeysOk = Boolean(
    typeof window !== "undefined" && window.isSecureContext && window.PublicKeyCredential,
  );

  const handleAddPasskey = async () => {
    setAddingPasskey(true);
    try {
      await registerPasskey(personId);
      setPasskeyMsg("Passkey saved on this device.");
      toast.success("Passkey saved on this device.");
    } catch (err: any) {
      toast.error(err?.message || "Could not save passkey");
    } finally {
      setAddingPasskey(false);
    }
  };

  return (
    <div className="space-y-2">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight text-foreground">
            {homesteadTitle(homestead, "Your Homestead")}
          </h1>
          <p className="text-sm text-muted-foreground">Signed in as {who}</p>
        </div>
        <div className="flex flex-wrap gap-2">
          {passkeysOk && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={addingPasskey}
              onClick={handleAddPasskey}
            >
              <KeyRound className="mr-1.5 size-3.5" />
              Add a passkey
            </Button>
          )}
          <Button type="button" size="sm" variant="outline" onClick={() => signOut()}>
            <LogOut className="mr-1.5 size-3.5" />
            Sign out
          </Button>
        </div>
      </div>
      {passkeyMsg && <p className="text-xs text-muted-foreground">{passkeyMsg}</p>}
    </div>
  );
}

export function MemberView() {
  const [loading, setLoading] = useState(true);
  const [apps, setApps] = useState<any[]>([]);
  const [shares, setShares] = useState<any[]>([]);
  const [conns, setConns] = useState<any[]>([]);

  const loadData = useCallback(async () => {
    const [appsRes, sharesRes, connsRes] = await Promise.all([
      api("GET", "apps").catch(() => ({ results: [] })),
      api("GET", "shares").catch(() => ({ results: [] })),
      api("GET", "agent-connections").catch(() => ({ results: [] })),
    ]);
    setApps((appsRes.results || []).filter((a: any) => a.has_pages && a.url));
    setShares(sharesRes.results || []);
    setConns(connsRes.results || []);
    setLoading(false);
  }, []);

  useEffect(() => {
    loadData();
  }, [loadData]);

  const handleDisconnect = async (c: any) => {
    try {
      await api("DELETE", c.path);
      toast.success(`Disconnected ${c.client_name}`);
      await loadData();
    } catch (err: any) {
      toast.error(err?.message || "Could not disconnect");
    }
  };

  const accessLabels: Record<string, string> = {
    ready: "Working",
    waiting: "Waiting for an admin",
    declined: "An admin said no",
  };

  return (
    <div className="mx-auto max-w-3xl px-4 py-8 space-y-8">
      <NarrowHomeHeader />
      <PwaInstallBanner />

      {loading ? (
        <div className="space-y-4">
          <Skeleton className="h-32 w-full rounded-xl" />
          <Skeleton className="h-32 w-full rounded-xl" />
        </div>
      ) : (
        <>
          <section className="space-y-3">
            <h2 className="text-lg font-semibold tracking-tight">Your apps</h2>
            {apps.length > 0 ? (
              <AppLauncherGrid apps={apps} />
            ) : (
              <Card>
                <CardContent className="py-5 text-sm text-muted-foreground">
                  No apps are installed yet. Once an admin installs an app, it will show up here.
                </CardContent>
              </Card>
            )}
          </section>

          {shares.length > 0 && (
            <section className="space-y-3">
              <h2 className="text-lg font-semibold tracking-tight">Shared with you</h2>
              <SharesGrid shares={shares} />
            </section>
          )}

          <section className="space-y-3">
            <h2 className="text-lg font-semibold tracking-tight">Ask an AI assistant</h2>
            <MemberAskAssistantCard />
          </section>

          <section className="space-y-3">
            <h2 className="text-lg font-semibold tracking-tight">
              Connected phone apps and assistants
            </h2>
            {conns.length > 0 ? (
              <Card>
                <Table>
                  <TableBody>
                    {conns.map((c) => (
                      <TableRow key={c.path || c.id}>
                        <TableCell className="font-medium">{c.client_name}</TableCell>
                        <TableCell className="text-xs text-muted-foreground">
                          {c.kind === "app" ? accessLabels[c.access] || "" : "Agent"}
                        </TableCell>
                        <TableCell className="text-xs text-muted-foreground">
                          {c.last_used_time
                            ? `Used ${when(c.last_used_time)}`
                            : `Connected ${when(c.create_time)}`}
                        </TableCell>
                        <TableCell className="text-right">
                          <Button
                            type="button"
                            size="sm"
                            variant="destructive"
                            onClick={() => handleDisconnect(c)}
                          >
                            <Trash2 className="mr-1.5 size-3.5" />
                            Disconnect
                          </Button>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </Card>
            ) : (
              <p className="text-sm text-muted-foreground">None yet.</p>
            )}
          </section>

          <PhoneCard />
        </>
      )}
    </div>
  );
}

export function GuestView() {
  const [loading, setLoading] = useState(true);
  const [shares, setShares] = useState<any[]>([]);

  useEffect(() => {
    api("GET", "shares")
      .then((res) => setShares(res.results || []))
      .catch(() => setShares([]))
      .finally(() => setLoading(false));
  }, []);

  return (
    <div className="mx-auto max-w-3xl px-4 py-8 space-y-8">
      <NarrowHomeHeader />
      <PwaInstallBanner />

      <section className="space-y-3">
        <h2 className="text-lg font-semibold tracking-tight">Shared with you</h2>
        {loading ? (
          <Skeleton className="h-32 w-full rounded-xl" />
        ) : shares.length > 0 ? (
          <SharesGrid shares={shares} />
        ) : (
          <Card>
            <CardContent className="py-5 text-sm text-muted-foreground">
              Nothing is shared with you right now. When your family shares a page with you, it will
              appear here.
            </CardContent>
          </Card>
        )}
      </section>
    </div>
  );
}

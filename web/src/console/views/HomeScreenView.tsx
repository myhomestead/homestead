import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ChevronDown,
  Copy,
  ExternalLink,
  KeyRound,
  LogOut,
  Monitor,
  Moon,
  Plus,
  Search,
  Share2,
  SlidersHorizontal,
  Smartphone,
  Sparkles,
  Sun,
  Trash2,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { personInitials, timeOfDayGreeting, when } from "@/lib/format";
import {
  getColorScheme,
  homesteadEmblem,
  setColorScheme,
  type ColorSchemeMode,
} from "@/lib/theme";
import { registerPasskey } from "@/lib/webauthn";
import { cn } from "@/lib/utils";
import { useHomestead } from "../context/HomesteadContext";
import { AppIcon } from "../components/AppIcon";
import { CommandPalette } from "../components/CommandPalette";
import { DevicePairingBar } from "../components/DevicePairingBar";
import { InboxBar } from "../components/InboxBar";
import { bestPhoneInvite } from "../components/InviteCard";
import { PwaInstallBanner } from "../components/PwaInstallBanner";
import { promptForAgentTask } from "../components/WishForAppCard";
import { EmptyState } from "@/components/shared/empty-state";
import { QrCode } from "@/components/shared/qr-code";
import { Avatar, AvatarFallback } from "@/components/ui/avatar";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Separator } from "@/components/ui/separator";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from "@/components/ui/sheet";
import { Skeleton } from "@/components/ui/skeleton";
import { Textarea } from "@/components/ui/textarea";

function PersonalPhoneSignInContent({ personId }: { personId: string }) {
  const [invite, setInvite] = useState<any>(null);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState("");

  useEffect(() => {
    let cancelled = false;
    api("POST", "invites", { person: `people/${personId}`, max_devices: 3 })
      .then((res) => {
        if (!cancelled) setInvite(res);
      })
      .catch((e: any) => {
        if (!cancelled) setErr(e?.message || "Could not create phone QR code.");
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [personId]);

  if (loading) return <Skeleton className="h-44 w-full rounded-lg" />;
  if (err) return <p className="text-xs text-destructive">{err}</p>;

  const picked = bestPhoneInvite(invite);
  const url = picked.url || invite?.invite_link || "";
  const svg = picked.svg || invite?.qr_svg || "";

  if (!svg && !url) {
    return (
      <p className="text-xs text-muted-foreground">
        Ask an admin to turn on Home Wi-Fi HTTPS, Tailscale, or a front door so phones can reach this Homestead.
      </p>
    );
  }

  return (
    <div className="space-y-3">
      <p className="text-[13px] text-muted-foreground">
        Scan this personal QR code with your phone camera to sign in without a password.
      </p>
      {svg && (
        <div className="flex justify-center">
          <QrCode svg={svg} className="size-44" />
        </div>
      )}
      {url && (
        <div className="space-y-2">
          <pre className="overflow-x-auto rounded-lg border border-border bg-muted/50 px-3 py-2 font-mono text-xs text-foreground">
            {url}
          </pre>
          <Button
            type="button"
            size="sm"
            variant="outline"
            className="w-full"
            onClick={async () => {
              await navigator.clipboard.writeText(url).catch(() => {});
              toast.success("Personal sign-in link copied");
            }}
          >
            <Copy className="mr-1.5 size-3.5" />
            Copy personal link
          </Button>
        </div>
      )}
    </div>
  );
}

function PhoneConnectContent() {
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

  if (!loaded) {
    return <Skeleton className="h-44 w-full rounded-lg" />;
  }

  if (!connectCode) {
    return (
      <p className="text-xs text-muted-foreground">
        Could not load a phone connection code right now.
      </p>
    );
  }

  if (!connectCode.phones_can_reach) {
    if (connectCode.lan_url && connectCode.lan_svg) {
      return (
        <div className="space-y-3">
          <p className="text-xs text-muted-foreground">
            On the same home Wi-Fi, scan this code on your phone or open:
          </p>
          <div className="flex justify-center">
            <QrCode svg={connectCode.lan_svg} className="size-48" />
          </div>
          <pre className="overflow-x-auto rounded-lg border border-border bg-muted/50 px-3 py-2 font-mono text-xs text-foreground">
            {connectCode.lan_url}
          </pre>
          <p className="text-xs text-muted-foreground">
            Want to reach your Homestead away from home too? An admin can turn on a front door or
            Tailscale.
          </p>
        </div>
      );
    }
    return (
      <p className="text-xs text-muted-foreground">
        Phones reach your Homestead on home Wi-Fi or through its front door. Once an admin turns one
        on, the code to scan shows here.
      </p>
    );
  }

  return (
    <div className="space-y-3">
      <p className="text-xs text-muted-foreground">
        In an app that works with Homestead, choose to connect, then scan this or type the address:
      </p>
      {connectCode.svg && (
        <div className="flex justify-center">
          <QrCode svg={connectCode.svg} className="size-48" />
        </div>
      )}
      <pre className="overflow-x-auto rounded-lg border border-border bg-muted/50 px-3 py-2 font-mono text-xs text-foreground">
        {connectCode.url}
      </pre>
    </div>
  );
}

function AskAssistantForm() {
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
    <div className="space-y-3">
      <p className="text-xs text-muted-foreground">
        Describe what you want in plain English, then run it with Codex or Gemini CLI on this
        computer, or copy the prompt into Claude, ChatGPT, Gemini, or Cursor.
      </p>
      <div className="space-y-1.5">
        <Label htmlFor="member-task-kind" className="text-xs">
          What would you like help with?
        </Label>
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
        <Label htmlFor="member-task-title" className="text-xs">
          Request
        </Label>
        <Input
          id="member-task-title"
          value={taskTitle}
          onChange={(e) => setTaskTitle(e.target.value)}
          placeholder='e.g. "Build a family recipe book"'
        />
      </div>
      <div className="space-y-1.5">
        <Label htmlFor="member-task-detail" className="text-xs">
          Extra details (optional)
        </Label>
        <Textarea
          id="member-task-detail"
          value={detail}
          onChange={(e) => setDetail(e.target.value)}
          placeholder="What fields, pages, or connections you want…"
          rows={3}
        />
      </div>
      <Button type="button" size="sm" disabled={saving} onClick={handleSubmit} className="w-full">
        {saving ? "Adding…" : "Add task"}
      </Button>

      {created && (
        <div className="space-y-2 rounded-lg border border-primary/25 bg-accent/50 p-3 text-xs">
          <p className="text-foreground">
            Added &ldquo;{created.title}&rdquo; to your assistant&apos;s task queue.
          </p>
          <Button
            type="button"
            size="sm"
            variant="outline"
            className="w-full"
            onClick={() => handleCopyPrompt(created)}
          >
            <Copy className="mr-1.5 size-3.5" />
            Copy prompt (Claude / MCP)
          </Button>
        </div>
      )}
    </div>
  );
}

interface AccountSheetProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  isGuest?: boolean;
}

function AccountSheet({ open, onOpenChange, isGuest = false }: AccountSheetProps) {
  const { homestead, me, badges, navigate, signOut } = useHomestead();
  const [scheme, setSchemeState] = useState<ColorSchemeMode>(() => getColorScheme());
  const [addingPasskey, setAddingPasskey] = useState(false);
  const [passkeyMsg, setPasskeyMsg] = useState("");
  const [myPhoneOpen, setMyPhoneOpen] = useState(false);
  const [phoneOpen, setPhoneOpen] = useState(false);
  const [assistantOpen, setAssistantOpen] = useState(false);
  const [conns, setConns] = useState<any[]>([]);
  const [connsLoaded, setConnsLoaded] = useState(false);

  const isAdmin = me?.role === "admin";
  const adminBadgeCount = (badges.proposals || 0) + (badges.approvals || 0);
  const personId = String(me?.principal || "").replace(/^people\//, "");
  const who = me?.display_name || personId || "You";
  const roleLabel = isAdmin ? "Admin" : isGuest ? "Guest" : "Family member";
  const passkeysOk = Boolean(
    typeof window !== "undefined" && window.isSecureContext && window.PublicKeyCredential,
  );

  const loadConns = useCallback(async () => {
    if (isGuest) return;
    try {
      const res = await api<{ results?: any[] }>("GET", "agent-connections");
      setConns(res.results || []);
    } catch {
      setConns([]);
    } finally {
      setConnsLoaded(true);
    }
  }, [isGuest]);

  useEffect(() => {
    if (open && !isGuest) {
      loadConns();
    }
  }, [open, isGuest, loadConns]);

  const handleScheme = (next: ColorSchemeMode) => {
    setSchemeState(next);
    setColorScheme(next, homestead);
  };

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

  const handleDisconnect = async (c: any) => {
    try {
      await api("DELETE", c.path);
      toast.success(`Disconnected ${c.client_name}`);
      await loadConns();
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
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent side="right" className="flex w-full flex-col gap-0 p-0 sm:max-w-md">
        <SheetHeader className="border-b border-border px-5 py-4 text-left">
          <div className="flex items-center gap-3 pr-6">
            <Avatar className="size-10">
              <AvatarFallback className="bg-primary/15 text-sm font-semibold text-primary">
                {personInitials(who)}
              </AvatarFallback>
            </Avatar>
            <div className="min-w-0">
              <SheetTitle className="truncate text-base">{who}</SheetTitle>
              <SheetDescription className="mt-0.5 text-[13px] text-muted-foreground">
                {roleLabel}
              </SheetDescription>
            </div>
          </div>
        </SheetHeader>

        <div className="flex-1 space-y-6 overflow-y-auto overscroll-contain px-5 py-5">
          {isAdmin && (
            <div className="rounded-xl border border-primary/20 bg-accent/45 p-4">
              <div className="flex items-center justify-between gap-3">
                <div className="min-w-0">
                  <div className="flex items-center gap-2 text-sm font-semibold text-foreground">
                    <SlidersHorizontal className="size-4 text-primary" />
                    <span>Admin Console</span>
                    {adminBadgeCount > 0 && (
                      <Badge variant="default" className="h-5 min-w-5 px-1.5 text-[11px] tabular-nums">
                        {adminBadgeCount}
                      </Badge>
                    )}
                  </div>
                  <p className="mt-0.5 text-[13px] text-muted-foreground">
                    Manage apps, people, data, backups, and settings.
                  </p>
                </div>
                <Button
                  size="sm"
                  onClick={() => {
                    onOpenChange(false);
                    navigate("#/admin");
                  }}
                >
                  Open
                </Button>
              </div>
            </div>
          )}

          {/* Appearance */}
          <section className="space-y-2">
            <h3 className="text-[13px] font-medium text-muted-foreground">
              Appearance
            </h3>
            <div className="grid grid-cols-3 gap-1.5 rounded-xl border border-border bg-muted/45 p-1">
              {(
                [
                  { id: "system", label: "Auto", icon: Monitor },
                  { id: "light", label: "Light", icon: Sun },
                  { id: "dark", label: "Dark", icon: Moon },
                ] as const
              ).map(({ id, label, icon: Icon }) => {
                const active = scheme === id;
                return (
                  <button
                    key={id}
                    type="button"
                    onClick={() => handleScheme(id)}
                    className={cn(
                      "flex items-center justify-center gap-1.5 rounded-lg px-2.5 py-1.5 text-[13px] font-medium transition-[background-color,color,box-shadow] duration-150",
                      active
                        ? "bg-card text-foreground shadow-2xs"
                        : "text-muted-foreground hover:text-foreground",
                    )}
                  >
                    <Icon className="size-3.5" />
                    {label}
                  </button>
                );
              })}
            </div>
          </section>

          {/* Sign-in & devices */}
          <section className="space-y-2.5">
            <h3 className="text-[13px] font-medium text-muted-foreground">
              Sign-in and devices
            </h3>
            {passkeysOk && (
              <div className="space-y-1.5">
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={addingPasskey}
                  onClick={handleAddPasskey}
                  className="w-full justify-start"
                >
                  <KeyRound className="mr-2 size-4 text-primary" />
                  {addingPasskey ? "Saving passkey…" : "Add a passkey on this device"}
                </Button>
                {passkeyMsg && <p className="text-xs text-muted-foreground">{passkeyMsg}</p>}
              </div>
            )}

            {!isGuest && personId && (
              <Collapsible open={myPhoneOpen} onOpenChange={setMyPhoneOpen}>
                <CollapsibleTrigger asChild>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="w-full justify-between"
                  >
                    <span className="flex items-center">
                      <Smartphone className="mr-2 size-4 text-primary" />
                      Open on my phone (QR sign-in)
                    </span>
                    <ChevronDown
                      className={cn(
                        "size-4 text-muted-foreground transition-transform",
                        myPhoneOpen && "rotate-180",
                      )}
                    />
                  </Button>
                </CollapsibleTrigger>
                <CollapsibleContent className="pt-2.5">
                  <div className="rounded-xl border border-border bg-card p-3.5">
                    {myPhoneOpen && <PersonalPhoneSignInContent personId={personId} />}
                  </div>
                </CollapsibleContent>
              </Collapsible>
            )}

            {!isGuest && (
              <Collapsible open={phoneOpen} onOpenChange={setPhoneOpen}>
                <CollapsibleTrigger asChild>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="w-full justify-between"
                  >
                    <span className="flex items-center">
                      <Smartphone className="mr-2 size-4 text-muted-foreground" />
                      Connect a native app (iOS / Android)
                    </span>
                    <ChevronDown
                      className={cn(
                        "size-4 text-muted-foreground transition-transform",
                        phoneOpen && "rotate-180",
                      )}
                    />
                  </Button>
                </CollapsibleTrigger>
                <CollapsibleContent className="pt-2.5">
                  <div className="rounded-xl border border-border bg-card p-3.5">
                    {phoneOpen && <PhoneConnectContent />}
                  </div>
                </CollapsibleContent>
              </Collapsible>
            )}
          </section>

          {!isGuest && (
            <>
              <Separator />

              {/* App Studio (admins) or Wish for an app (family members) */}
              <section className="space-y-2.5">
                <h3 className="text-[13px] font-medium text-muted-foreground">
                  Custom apps
                </h3>
                {isAdmin ? (
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="w-full justify-start"
                    onClick={() => {
                      onOpenChange(false);
                      navigate("#/studio");
                    }}
                  >
                    <Sparkles className="mr-2 size-4 text-primary" />
                    Build or customize an app in App Studio
                  </Button>
                ) : (
                  <Collapsible open={assistantOpen} onOpenChange={setAssistantOpen}>
                    <CollapsibleTrigger asChild>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        className="w-full justify-between"
                      >
                        <span className="flex items-center">
                          <Sparkles className="mr-2 size-4 text-primary" />
                          Wish for a new app
                        </span>
                        <ChevronDown
                          className={cn(
                            "size-4 text-muted-foreground transition-transform",
                            assistantOpen && "rotate-180",
                          )}
                        />
                      </Button>
                    </CollapsibleTrigger>
                    <CollapsibleContent className="pt-2.5">
                      <div className="rounded-xl border border-border bg-card p-3.5">
                        <AskAssistantForm />
                      </div>
                    </CollapsibleContent>
                  </Collapsible>
                )}
              </section>

              {/* Connected phone apps and assistants */}
              <section className="space-y-2.5">
                <h3 className="text-[13px] font-medium text-muted-foreground">
                  Connected apps and assistants
                </h3>
                {!connsLoaded ? (
                  <Skeleton className="h-14 w-full rounded-lg" />
                ) : conns.length > 0 ? (
                  <div className="divide-y divide-border rounded-xl border border-border bg-card">
                    {conns.map((c) => (
                      <div
                        key={c.path || c.id}
                        className="flex items-center justify-between gap-3 px-3.5 py-2.5"
                      >
                        <div className="min-w-0">
                          <div className="truncate text-sm font-medium text-foreground">
                            {c.client_name}
                          </div>
                          <div className="text-xs text-muted-foreground">
                            {c.kind === "app" ? accessLabels[c.access] || "" : "Agent"}
                            {" · "}
                            {c.last_used_time
                              ? `Used ${when(c.last_used_time)}`
                              : `Connected ${when(c.create_time)}`}
                          </div>
                        </div>
                        <Button
                          type="button"
                          size="icon"
                          variant="ghost"
                          className="size-8 shrink-0 text-muted-foreground hover:text-destructive"
                          aria-label={`Disconnect ${c.client_name}`}
                          onClick={() => handleDisconnect(c)}
                        >
                          <Trash2 className="size-4" />
                        </Button>
                      </div>
                    ))}
                  </div>
                ) : (
                  <p className="text-xs text-muted-foreground">
                    No phone apps or assistants connected yet.
                  </p>
                )}
              </section>
            </>
          )}
        </div>

        <div className="border-t border-border p-4">
          <Button
            type="button"
            variant="outline"
            className="w-full"
            onClick={() => signOut()}
          >
            <LogOut className="mr-2 size-4" />
            Sign out
          </Button>
        </div>
      </SheetContent>
    </Sheet>
  );
}

interface HomeTopBarProps {
  onOpenAccount: () => void;
  onOpenQuickJump?: () => void;
}

function HomeTopBar({ onOpenAccount, onOpenQuickJump }: HomeTopBarProps) {
  const { homestead, me, badges } = useHomestead();
  const isAdmin = me?.role === "admin";
  const adminBadgeCount = (badges.proposals || 0) + (badges.approvals || 0);
  const personId = String(me?.principal || "").replace(/^people\//, "");
  const who = me?.display_name || personId || "Account";
  const firstName = who.split(/\s+/)[0] || who;
  const emblem = homesteadEmblem(homestead);
  const homeName = (homestead?.display_name as string) || "Your Homestead";

  return (
    <header className="sticky top-0 z-20 border-b border-border/60 bg-background/85 backdrop-blur-md">
      <div className="mx-auto flex h-15 max-w-4xl items-center justify-between gap-3 px-4 sm:px-6">
        <a
          href="#/"
          className="flex min-w-0 items-center gap-2.5 transition-opacity duration-150 hover:opacity-80"
        >
          <span
            aria-hidden="true"
            className="inline-flex size-8 shrink-0 items-center justify-center rounded-xl border border-primary/20 bg-accent text-base"
          >
            {emblem}
          </span>
          <span className="truncate text-base font-semibold tracking-tight text-foreground sm:text-[17px]">
            {homeName}
          </span>
        </a>

        <div className="flex shrink-0 items-center gap-2">
          {onOpenQuickJump && (
            <Button
              type="button"
              size="sm"
              variant="ghost"
              onClick={onOpenQuickJump}
              aria-label="Quick jump"
              className="h-9 gap-2 rounded-full px-3 text-[13px] font-normal text-muted-foreground hover:bg-card hover:text-foreground"
            >
              <Search className="size-4" />
              <span className="hidden sm:inline">Search</span>
              <kbd className="hidden rounded border border-border bg-card px-1.5 py-0.5 font-mono text-[11px] sm:inline">
                ⌘K
              </kbd>
            </Button>
          )}
          {isAdmin && (
            <Button
              asChild
              size="sm"
              variant="outline"
              className="h-9 gap-1.5 rounded-full bg-card/85 px-3.5 text-[13px] font-medium"
            >
              <a href="#/admin">
                <SlidersHorizontal className="size-3.5 text-primary" />
                <span>Admin</span>
                {adminBadgeCount > 0 && (
                  <span className="inline-flex h-5 min-w-5 items-center justify-center rounded-full bg-primary px-1.5 text-[11px] font-semibold text-primary-foreground tabular-nums">
                    {adminBadgeCount}
                  </span>
                )}
              </a>
            </Button>
          )}

          <button
            type="button"
            onClick={onOpenAccount}
            aria-label="Account and tools"
            className="inline-flex h-9 items-center gap-2 rounded-full border border-border bg-card/85 py-1 pr-3 pl-1.5 text-[13px] font-medium text-foreground transition-[border-color,background-color] duration-150 hover:border-primary/40 hover:bg-accent/40 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
          >
            <Avatar className="size-6">
              <AvatarFallback className="bg-primary/15 text-[11px] font-semibold text-primary">
                {personInitials(who)}
              </AvatarFallback>
            </Avatar>
            <span className="hidden max-w-[100px] truncate sm:inline">{firstName}</span>
            <ChevronDown className="size-3.5 text-muted-foreground" />
          </button>
        </div>
      </div>
    </header>
  );
}

function SharesSection({ shares }: { shares: any[] }) {
  return (
    <section className="space-y-3.5">
      <div className="flex items-center gap-2">
        <Share2 className="size-4 text-muted-foreground" />
        <h2 className="text-base font-semibold tracking-tight text-foreground">
          Shared with you
        </h2>
      </div>
      <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
        {shares.map((s, idx) => (
          <a
            key={s.path || idx}
            href={`/v1/${s.path}:open`}
            className="group flex items-center justify-between gap-3 rounded-2xl border border-border bg-card p-4 transition-[border-color,box-shadow,transform] duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] hover:-translate-y-0.5 hover:border-primary/40 hover:shadow-sm focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
          >
            <div className="min-w-0">
              <div className="truncate text-[15px] font-medium text-foreground">
                {s.display_name || s.surface}
              </div>
              <p className="mt-0.5 truncate text-[13px] text-muted-foreground">
                {s.app_display_name || String(s.app || "").replace(/^apps\//, "")}
                {s.update_time ? ` · ${when(s.update_time)}` : ""}
              </p>
            </div>
            <ExternalLink className="size-4 shrink-0 text-muted-foreground transition-colors duration-150 group-hover:text-primary" />
          </a>
        ))}
      </div>
    </section>
  );
}

export function HomeScreenView() {
  const { me, homestead } = useHomestead();
  const [loading, setLoading] = useState(true);
  const [apps, setApps] = useState<any[]>([]);
  const [shares, setShares] = useState<any[]>([]);
  const [search, setSearch] = useState("");
  const [accountOpen, setAccountOpen] = useState(false);
  const [showWelcomeBanner, setShowWelcomeBanner] = useState(() => {
    try {
      return localStorage.getItem("homestead.welcome.banner") === "1";
    } catch {
      return false;
    }
  });
  const [cmdOpen, setCmdOpen] = useState(false);

  const dismissWelcomeBanner = () => {
    setShowWelcomeBanner(false);
    try {
      localStorage.removeItem("homestead.welcome.banner");
    } catch {
      // ignore
    }
  };

  const isAdmin = me?.role === "admin";
  const personId = String(me?.principal || "").replace(/^people\//, "");
  const who = me?.display_name || personId;
  const firstName = who ? who.split(/\s+/)[0] : "";

  const loadData = useCallback(async () => {
    const [appsRes, sharesRes] = await Promise.all([
      api<{ results?: any[] }>("GET", "apps").catch(() => ({ results: [] })),
      api<{ results?: any[] }>("GET", "shares").catch(() => ({ results: [] })),
    ]);
    setApps((appsRes.results || []).filter((a: any) => a.has_pages && a.url));
    setShares(sharesRes.results || []);
    setLoading(false);
  }, []);

  useEffect(() => {
    loadData();
  }, [loadData]);

  const filteredApps = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return apps;
    return apps.filter((a) => {
      const hay = `${a.display_name || ""} ${a.id || ""} ${a.description || ""}`.toLowerCase();
      return hay.includes(q);
    });
  }, [apps, search]);

  return (
    <div className="flex min-h-dvh flex-col bg-background">
      {isAdmin && <DevicePairingBar />}
      <HomeTopBar
        onOpenAccount={() => setAccountOpen(true)}
        onOpenQuickJump={() => setCmdOpen(true)}
      />

      <main
        id="main"
        tabIndex={-1}
        className="mx-auto w-full max-w-4xl flex-1 px-4 pt-6 pb-16 sm:px-6 sm:pt-8"
      >
        <PwaInstallBanner />

        {showWelcomeBanner && (
          <div className="hs-anim-pop mb-6 flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-primary/25 bg-accent/60 px-4 py-3 text-sm">
            <div className="flex items-center gap-2.5">
              <Sparkles className="size-4 shrink-0 text-primary" />
              <div>
                <span className="font-semibold text-foreground">
                  Welcome home to {(homestead?.display_name as string) || "your Homestead"}.
                </span>{" "}
                <span className="text-muted-foreground">
                  {apps.length > 0
                    ? `Try opening ${apps[0].display_name || "an app"}. Changes sync right to your family's phones.`
                    : "Add a starter app or design a custom one in App Studio whenever you're ready."}
                </span>
              </div>
            </div>
            <Button size="sm" variant="ghost" onClick={dismissWelcomeBanner} className="h-8 text-[13px]">
              Got it
            </Button>
          </div>
        )}

        <div className="space-y-9">
          {/* Art-directed Homestead Greeting Stage */}
          <section className="relative overflow-hidden rounded-3xl border border-border/80 bg-[#f3f6f1] shadow-[0_1px_2px_rgba(16,24,20,0.04),0_12px_32px_-16px_rgba(16,24,20,0.08)] dark:bg-[#1a221d]">
            {/* Mobile artwork strip cleanly above greeting */}
            <div className="relative h-36 w-full overflow-hidden sm:hidden">
              <img
                src="/console/art/home-hearth.jpg"
                alt=""
                className="size-full object-cover object-[82%_center] dark:opacity-75"
              />
              <div
                aria-hidden="true"
                className="pointer-events-none absolute inset-x-0 bottom-0 h-10 bg-gradient-to-t from-[#f3f6f1] to-transparent dark:from-[#1a221d]"
              />
            </div>

            {/* Desktop panoramic artwork behind left clearing */}
            <img
              src="/console/art/home-hearth.jpg"
              alt=""
              className="pointer-events-none absolute inset-0 hidden size-full object-cover object-right opacity-95 sm:block dark:opacity-55"
            />
            <div
              aria-hidden="true"
              className="pointer-events-none absolute inset-0 hidden bg-gradient-to-r from-[#f3f6f1] via-[#f3f6f1]/68 to-transparent sm:block dark:from-[#18201b] dark:via-[#18201b]/88 dark:to-[#18201b]/20"
            />

            <div className="relative flex flex-col justify-between gap-4 px-5 pt-2 pb-5 sm:min-h-[192px] sm:flex-row sm:items-end sm:p-8">
              <div className="max-w-md space-y-1.5">
                <h1 className="text-[1.75rem] leading-[1.1] font-semibold tracking-[-0.03em] text-foreground sm:text-[2.25rem]">
                  {firstName ? `${timeOfDayGreeting()}, ${firstName}` : timeOfDayGreeting()}
                </h1>
                <p className="text-[15px] text-muted-foreground tabular-nums">
                  {loading
                    ? "Loading your apps…"
                    : apps.length === 0
                      ? "Your family's apps will live right here."
                      : apps.length === 1
                        ? "1 app ready to open"
                        : `${apps.length} apps ready to open`}
                </p>
              </div>

              {apps.length > 6 && (
                <div className="relative w-full sm:w-64">
                  <Search className="pointer-events-none absolute top-1/2 left-3.5 size-4 -translate-y-1/2 text-muted-foreground" />
                  <Input
                    type="search"
                    value={search}
                    onChange={(e) => setSearch(e.target.value)}
                    placeholder="Find an app…"
                    aria-label="Find an app"
                    className="h-10 rounded-full bg-card/95 pl-10 text-sm shadow-2xs backdrop-blur-xs"
                  />
                </div>
              )}
            </div>
          </section>

          {/* Universal Household Inbox drop-zone */}
          <InboxBar />

          {/* Home Screen App Launcher Grid */}
          <section aria-label="Apps">
            {loading ? (
              <div className="grid grid-cols-[repeat(auto-fill,minmax(6rem,1fr))] gap-x-3 gap-y-6 sm:grid-cols-[repeat(auto-fill,minmax(7rem,1fr))] sm:gap-x-5 sm:gap-y-7">
                {Array.from({ length: 6 }).map((_, idx) => (
                  <div key={idx} className="flex flex-col items-center gap-2.5 p-2">
                    <Skeleton className="aspect-square size-[68px] rounded-[24%] sm:size-[76px]" />
                    <Skeleton className="h-3.5 w-16 rounded" />
                  </div>
                ))}
              </div>
            ) : apps.length === 0 ? (
              <EmptyState
                artwork="apps"
                title="No apps installed yet"
                detail={
                  isAdmin
                    ? "Add ready-made apps for your family or craft a custom one in App Studio."
                    : "Once an admin adds an app for your Homestead, it will show up right here."
                }
                action={
                  isAdmin ? (
                    <Button asChild>
                      <a href="#/apps">Explore apps</a>
                    </Button>
                  ) : undefined
                }
              />
            ) : filteredApps.length === 0 ? (
              <p className="py-8 text-center text-sm text-muted-foreground">
                No apps match &ldquo;{search.trim()}&rdquo;.
              </p>
            ) : (
              <div className="grid grid-cols-[repeat(auto-fill,minmax(6rem,1fr))] gap-x-3 gap-y-6 sm:grid-cols-[repeat(auto-fill,minmax(7rem,1fr))] sm:gap-x-5 sm:gap-y-7">
                {filteredApps.map((a) => (
                  <a
                    key={a.id}
                    href={a.url}
                    title={
                      a.description
                        ? `${a.display_name || a.id}: ${a.description}`
                        : a.display_name || a.id
                    }
                    className="group flex flex-col items-center gap-2.5 rounded-2xl p-2 text-center transition-colors duration-150 hover:bg-accent/45 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
                  >
                    <AppIcon
                      app={a}
                      size="lg"
                      className="motion-safe:transition-[transform,box-shadow] motion-safe:duration-200 motion-safe:ease-[cubic-bezier(0.22,1,0.36,1)] motion-safe:group-hover:-translate-y-1 motion-safe:group-hover:shadow-md motion-safe:group-active:scale-95"
                    />
                    <span className="line-clamp-2 max-w-[7rem] overflow-clip text-[13px] leading-snug font-medium text-foreground sm:text-sm">
                      {a.display_name || a.id}
                    </span>
                  </a>
                ))}

                {isAdmin && !search.trim() && (
                  <a
                    href="#/apps"
                    className="group flex flex-col items-center gap-2.5 rounded-2xl p-2 text-center transition-colors duration-150 hover:bg-accent/45 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
                  >
                    <span
                      aria-hidden="true"
                      className="inline-flex aspect-square size-[68px] shrink-0 items-center justify-center rounded-[24%] border-2 border-dashed border-border bg-card/70 text-muted-foreground transition-[border-color,color,transform] duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] group-hover:border-primary/50 group-hover:text-primary motion-safe:group-hover:-translate-y-1 motion-safe:group-active:scale-95 sm:size-[76px]"
                    >
                      <Plus className="size-7" strokeWidth={1.75} />
                    </span>
                    <span className="max-w-[7rem] text-[13px] leading-snug font-medium text-muted-foreground group-hover:text-foreground sm:text-sm">
                      Add apps
                    </span>
                  </a>
                )}
              </div>
            )}
          </section>

          {/* Shared with you */}
          {!loading && shares.length > 0 && <SharesSection shares={shares} />}
        </div>
      </main>

      <AccountSheet open={accountOpen} onOpenChange={setAccountOpen} />
      <CommandPalette open={cmdOpen} onOpenChange={setCmdOpen} />
    </div>
  );
}

export function GuestView() {
  const { me } = useHomestead();
  const [loading, setLoading] = useState(true);
  const [shares, setShares] = useState<any[]>([]);
  const [accountOpen, setAccountOpen] = useState(false);

  const personId = String(me?.principal || "").replace(/^people\//, "");
  const who = me?.display_name || personId;
  const firstName = who ? who.split(/\s+/)[0] : "";

  useEffect(() => {
    api<{ results?: any[] }>("GET", "shares")
      .then((res) => setShares(res.results || []))
      .catch(() => setShares([]))
      .finally(() => setLoading(false));
  }, []);

  return (
    <div className="flex min-h-dvh flex-col bg-background">
      <HomeTopBar onOpenAccount={() => setAccountOpen(true)} />

      <main
        id="main"
        tabIndex={-1}
        className="mx-auto w-full max-w-4xl flex-1 px-4 pt-8 pb-16 sm:px-6 sm:pt-10"
      >
        <PwaInstallBanner />

        <div className="space-y-8">
          <div className="space-y-1">
            <h1 className="text-[1.75rem] leading-[1.15] font-semibold tracking-[-0.025em] text-foreground sm:text-[2rem]">
              {firstName ? `${timeOfDayGreeting()}, ${firstName}` : timeOfDayGreeting()}
            </h1>
            <p className="text-[15px] text-muted-foreground">
              Pages shared with you on this Homestead
            </p>
          </div>

          {loading ? (
            <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
              <Skeleton className="h-24 rounded-2xl" />
              <Skeleton className="h-24 rounded-2xl" />
            </div>
          ) : shares.length > 0 ? (
            <SharesSection shares={shares} />
          ) : (
            <EmptyState
              artwork="shares"
              title="Nothing shared yet"
              detail="When your family shares a page with you, it will appear right here."
            />
          )}
        </div>
      </main>

      <AccountSheet open={accountOpen} onOpenChange={setAccountOpen} isGuest />
    </div>
  );
}

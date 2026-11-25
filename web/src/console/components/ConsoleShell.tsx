import { useEffect, useState, type ReactNode } from "react";
import {
  DoorOpen,
  Home,
  Inbox,
  LayoutGrid,
  LogOut,
  Menu,
  Moon,
  Search,
  Send,
  Settings,
  Sparkles,
  Sun,
  Users,
  Wifi,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { collectionIcon, title } from "@/lib/format";
import { homesteadTitle, isDarkActive, setColorScheme } from "@/lib/theme";
import { cn } from "@/lib/utils";
import { useHomestead } from "../context/HomesteadContext";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { Separator } from "@/components/ui/separator";
import { Sheet, SheetContent, SheetHeader, SheetTitle } from "@/components/ui/sheet";
import {
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator,
} from "@/components/ui/command";
import { ScrollArea } from "@/components/ui/scroll-area";

interface PairingReq {
  id: string;
  device_name?: string;
}

function DevicePairingBar() {
  const { me } = useHomestead();
  const [pending, setPending] = useState<PairingReq[]>([]);
  const [people, setPeople] = useState<any[]>([]);
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [selectedPerson, setSelectedPerson] = useState<Record<string, string>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});

  useEffect(() => {
    if (!me || me.role !== "admin") return;
    let active = true;
    const load = async () => {
      if (document.hidden) return;
      try {
        const res = await api<{ results?: PairingReq[] }>("GET", "device-pairings");
        if (!active) return;
        const list = res.results || [];
        setPending(list);
        if (list.length > 0 && people.length === 0) {
          const p = await api<{ results?: any[] }>("GET", "people").catch(() => ({ results: [] }));
          if (active) setPeople(p.results || []);
        }
      } catch {
        // ignore transient poll failures
      }
    };
    load();
    const timer = setInterval(load, 4000);
    return () => {
      active = false;
      clearInterval(timer);
    };
  }, [me, people.length]);

  if (!pending.length) return null;

  const myPrincipal = me?.principal || "";
  const peopleList = people.length
    ? people
    : [{ path: myPrincipal, display_name: me?.display_name || "Me" }];

  return (
    <div
      role="region"
      aria-label="Device sign-in requests"
      className="border-b border-primary/25 bg-accent/60 px-4 py-3"
    >
      <div className="mx-auto flex max-w-5xl flex-col gap-2.5">
        {pending.map((req) => {
          const personVal = selectedPerson[req.id] || myPrincipal || peopleList[0]?.path || "";
          return (
            <div key={req.id} className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex items-center gap-2 text-sm">
                <Wifi className="size-4 text-primary shrink-0" />
                <span className="font-medium text-foreground">Device on Home Wi-Fi wants to sign in:</span>
                <span className="text-muted-foreground">
                  {req.device_name || "Browser"} — enter the 6-digit code shown on its screen
                </span>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <Input
                  type="text"
                  inputMode="numeric"
                  autoComplete="off"
                  placeholder="6-digit code"
                  aria-label="Enter the 6-digit code shown on the device"
                  value={drafts[req.id] || ""}
                  onChange={(e) => setDrafts((d) => ({ ...d, [req.id]: e.target.value }))}
                  className="h-8 w-32 bg-card font-mono text-sm"
                />
                <select
                  aria-label={`Approve ${req.device_name || "device"} as`}
                  value={personVal}
                  onChange={(e) => setSelectedPerson((p) => ({ ...p, [req.id]: e.target.value }))}
                  className="h-8 rounded-md border border-input bg-card px-2 text-sm text-foreground"
                >
                  {peopleList.map((p) => {
                    const pPath = p.path || `people/${p.id}`;
                    return (
                      <option key={pPath} value={pPath}>
                        {p.display_name || pPath}
                      </option>
                    );
                  })}
                </select>
                <Button
                  size="sm"
                  onClick={async () => {
                    setErrors((prev) => ({ ...prev, [req.id]: "" }));
                    try {
                      await api("POST", `device-pairings/${req.id}:approve`, {
                        code: (drafts[req.id] || "").trim(),
                        person: personVal,
                      });
                      toast.success("Device approved");
                      setPending((prev) => prev.filter((x) => x.id !== req.id));
                    } catch (e: any) {
                      setErrors((prev) => ({ ...prev, [req.id]: e?.message || String(e) }));
                    }
                  }}
                >
                  Approve
                </Button>
                <Button
                  size="sm"
                  variant="destructive"
                  onClick={async () => {
                    await api("POST", `device-pairings/${req.id}:deny`, {});
                    setPending((prev) => prev.filter((x) => x.id !== req.id));
                  }}
                >
                  Deny
                </Button>
                {errors[req.id] && (
                  <span className="text-xs font-medium text-destructive">{errors[req.id]}</span>
                )}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}

interface ConsoleShellProps {
  children: ReactNode;
  hideChrome?: boolean;
}

export function ConsoleShell({ children, hideChrome = false }: ConsoleShellProps) {
  const { homestead, types, badges, online, hash, navigate, signOut } = useHomestead();
  const [mobileOpen, setMobileOpen] = useState(false);
  const [cmdOpen, setCmdOpen] = useState(false);
  const [cmdApps, setCmdApps] = useState<any[]>([]);

  const path = (hash.startsWith("#") ? hash.slice(1) : hash).split("?")[0] || "/";
  const brandTitle = homesteadTitle(homestead, "Homestead");

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setCmdOpen((open) => !open);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  useEffect(() => {
    if (!cmdOpen) return;
    api<{ results?: any[] }>("GET", "apps")
      .then((res) => setCmdApps((res.results || []).filter((a) => a.has_pages && a.url)))
      .catch(() => setCmdApps([]));
  }, [cmdOpen]);

  if (hideChrome) {
    return (
      <div className="min-h-screen bg-background">
        <DevicePairingBar />
        <main className="mx-auto max-w-4xl px-4 py-8 sm:px-6">{children}</main>
      </div>
    );
  }

  const isActive = (href: string) => {
    const clean = href.slice(1);
    return clean === path || (clean !== "/" && path.startsWith(clean + "/"));
  };

  const dataCollections = types.filter((t) => t.name !== "people");

  const navItems = [
    { href: "#/apps", label: "Apps", icon: LayoutGrid },
    { href: "#/studio", label: "App Studio", icon: Sparkles },
    { href: "#/people", label: "People and sharing", icon: Users },
    { href: "#/proposals", label: "Proposals", icon: Inbox, badge: badges.proposals },
    { href: "#/outbox", label: "Messages to send", icon: Send, badge: badges.outbox },
    { href: "#/settings", label: "Settings", icon: Settings },
  ];

  const SidebarContent = (
    <div className="flex h-full flex-col">
      <div className="px-4 pt-5 pb-3">
        <a
          href="#/"
          onClick={() => setMobileOpen(false)}
          className="block rounded-lg transition-opacity hover:opacity-85"
        >
          <div className="truncate text-base font-semibold tracking-tight text-sidebar-foreground">
            {brandTitle}
          </div>
          <div className="text-xs text-muted-foreground">Your Homestead</div>
        </a>
      </div>

      <div className="px-3 pb-3">
        <Button
          type="button"
          variant="outline"
          onClick={() => {
            setMobileOpen(false);
            setCmdOpen(true);
          }}
          className="h-9 w-full justify-between bg-card/80 px-2.5 text-xs font-normal text-muted-foreground hover:text-foreground"
        >
          <span className="flex items-center gap-2">
            <Search className="size-3.5" />
            Quick jump…
          </span>
          <kbd className="rounded border border-border bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
            ⌘K
          </kbd>
        </Button>
      </div>

      <ScrollArea className="flex-1 px-3">
        <nav aria-label="Main" className="space-y-1 pb-4">
          <a
            href="#/"
            onClick={() => setMobileOpen(false)}
            className={cn(
              "flex items-center gap-2.5 rounded-lg px-2.5 py-2 text-sm font-medium transition-colors",
              isActive("#/")
                ? "bg-primary/12 text-primary"
                : "text-sidebar-foreground/80 hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
            )}
          >
            <Home className="size-4 shrink-0" />
            <span>Home</span>
          </a>

          {dataCollections.length > 0 && (
            <div className="pt-4">
              <div className="px-2.5 pb-1.5 text-[11px] font-semibold uppercase tracking-wider text-muted-foreground">
                Your data
              </div>
              <div className="space-y-0.5">
                {dataCollections.map((t) => {
                  const href = `#/c/${t.name}`;
                  const active = isActive(href);
                  return (
                    <a
                      key={t.name}
                      href={href}
                      onClick={() => setMobileOpen(false)}
                      className={cn(
                        "flex items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-sm font-medium transition-colors",
                        active
                          ? "bg-primary/12 text-primary"
                          : "text-sidebar-foreground/80 hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
                      )}
                    >
                      <span aria-hidden="true" className="text-sm">
                        {collectionIcon(t.name)}
                      </span>
                      <span className="truncate">{title(t.name)}</span>
                    </a>
                  );
                })}
              </div>
            </div>
          )}

          <div className="pt-4">
            <div className="px-2.5 pb-1.5 text-[11px] font-semibold uppercase tracking-wider text-muted-foreground">
              Manage
            </div>
            <div className="space-y-0.5">
              {navItems.map(({ href, label, icon: Icon, badge: count }) => {
                const active = isActive(href);
                return (
                  <a
                    key={href}
                    href={href}
                    onClick={() => setMobileOpen(false)}
                    className={cn(
                      "flex items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-sm font-medium transition-colors",
                      active
                        ? "bg-primary/12 text-primary"
                        : "text-sidebar-foreground/80 hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
                    )}
                  >
                    <span className="flex items-center gap-2.5 truncate">
                      <Icon className="size-4 shrink-0" />
                      <span className="truncate">{label}</span>
                    </span>
                    {count ? (
                      <Badge variant="default" className="h-5 min-w-5 px-1.5 text-[11px]">
                        {count}
                      </Badge>
                    ) : null}
                  </a>
                );
              })}
            </div>
          </div>
        </nav>
      </ScrollArea>

      <Separator />
      <div className="flex items-center justify-between px-4 py-3 text-xs">
        <div className="flex items-center gap-2 text-muted-foreground">
          <span
            className={cn(
              "size-2 rounded-full",
              online ? "bg-ok" : "bg-destructive",
            )}
            aria-hidden="true"
          />
          <span>{online ? "Online" : "Can't reach your Homestead"}</span>
        </div>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          onClick={signOut}
          className="h-7 gap-1 px-2 text-xs text-muted-foreground hover:text-foreground"
        >
          <LogOut className="size-3.5" />
          Sign out
        </Button>
      </div>
    </div>
  );

  return (
    <div className="min-h-screen bg-background">
      <DevicePairingBar />

      {/* Mobile Header */}
      <header className="sticky top-0 z-30 flex h-14 items-center justify-between border-b border-border bg-card/90 px-3 backdrop-blur-md md:hidden">
        <Button
          type="button"
          variant="ghost"
          size="icon"
          aria-label="Open menu"
          onClick={() => setMobileOpen(true)}
        >
          <Menu className="size-5" />
        </Button>
        <a href="#/" className="truncate text-sm font-semibold text-foreground">
          {brandTitle}
        </a>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          aria-label="Quick jump"
          onClick={() => setCmdOpen(true)}
        >
          <Search className="size-5" />
        </Button>
      </header>

      {/* Mobile Drawer */}
      <Sheet open={mobileOpen} onOpenChange={setMobileOpen}>
        <SheetContent side="left" className="w-72 bg-sidebar p-0">
          <SheetHeader className="sr-only">
            <SheetTitle>Navigation</SheetTitle>
          </SheetHeader>
          {SidebarContent}
        </SheetContent>
      </Sheet>

      {/* Desktop Layout */}
      <div className="mx-auto flex min-h-screen max-w-[1440px]">
        <aside className="sticky top-0 hidden h-screen w-64 shrink-0 border-r border-sidebar-border bg-sidebar md:block">
          {SidebarContent}
        </aside>
        <main id="main" tabIndex={-1} className="min-w-0 flex-1 px-4 py-6 sm:px-8 sm:py-8">
          <div className="mx-auto max-w-5xl">{children}</div>
        </main>
      </div>

      {/* Command Palette (⌘K) */}
      <CommandDialog open={cmdOpen} onOpenChange={setCmdOpen}>
        <CommandInput placeholder="Jump to an app, data collection, or action…" />
        <CommandList>
          <CommandEmpty>No matching apps, data, or actions.</CommandEmpty>
          {cmdApps.length > 0 && (
            <>
              <CommandGroup heading="Apps">
                {cmdApps.map((a) => (
                  <CommandItem
                    key={a.id}
                    onSelect={() => {
                      setCmdOpen(false);
                      window.open(a.url, "_blank", "noopener");
                    }}
                  >
                    <LayoutGrid className="mr-2 size-4" />
                    <span>{a.display_name || a.id}</span>
                  </CommandItem>
                ))}
              </CommandGroup>
              <CommandSeparator />
            </>
          )}
          <CommandGroup heading="Navigate">
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/"); }}>
              <Home className="mr-2 size-4" />
              Home
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/apps"); }}>
              <LayoutGrid className="mr-2 size-4" />
              Apps & Catalog
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/studio"); }}>
              <Sparkles className="mr-2 size-4" />
              App Studio
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/people"); }}>
              <Users className="mr-2 size-4" />
              People and sharing
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/proposals"); }}>
              <Inbox className="mr-2 size-4" />
              Proposals
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/outbox"); }}>
              <Send className="mr-2 size-4" />
              Messages to send
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/front-door"); }}>
              <DoorOpen className="mr-2 size-4" />
              Front door & remote access
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/settings"); }}>
              <Settings className="mr-2 size-4" />
              Settings
            </CommandItem>
          </CommandGroup>

          {dataCollections.length > 0 && (
            <>
              <CommandSeparator />
              <CommandGroup heading="Your data">
                {dataCollections.map((t) => (
                  <CommandItem
                    key={t.name}
                    onSelect={() => {
                      setCmdOpen(false);
                      navigate(`#/c/${t.name}`);
                    }}
                  >
                    <span className="mr-2">{collectionIcon(t.name)}</span>
                    {title(t.name)}
                  </CommandItem>
                ))}
              </CommandGroup>
            </>
          )}

          <CommandSeparator />
          <CommandGroup heading="Preferences">
            <CommandItem
              onSelect={() => {
                setCmdOpen(false);
                const next = isDarkActive() ? "light" : "dark";
                setColorScheme(next, homestead);
                toast(next === "dark" ? "Dark mode enabled" : "Light mode enabled");
              }}
            >
              {isDarkActive() ? <Sun className="mr-2 size-4" /> : <Moon className="mr-2 size-4" />}
              {isDarkActive() ? "Switch to Light Mode" : "Switch to Dark Mode"}
            </CommandItem>
          </CommandGroup>
        </CommandList>
      </CommandDialog>
    </div>
  );
}

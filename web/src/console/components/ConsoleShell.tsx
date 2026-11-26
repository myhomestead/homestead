import { useEffect, useState, type ReactNode } from "react";
import {
  ArrowLeft,
  Bot,
  Database,
  DoorOpen,
  FileText,
  Home,
  Inbox,
  LayoutDashboard,
  LayoutGrid,
  LogOut,
  Menu,
  Moon,
  Search,
  Settings,
  Sun,
  Users,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { collectionIcon, title } from "@/lib/format";
import { homesteadTitle, isDarkActive, setColorScheme } from "@/lib/theme";
import { cn } from "@/lib/utils";
import { useHomestead } from "../context/HomesteadContext";
import { DevicePairingBar } from "./DevicePairingBar";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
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

interface ConsoleShellProps {
  children: ReactNode;
  hideChrome?: boolean;
}

export function ConsoleShell({ children, hideChrome = false }: ConsoleShellProps) {
  const { homestead, types, badges, online, hash, navigate, signOut } = useHomestead();
  const [mobileOpen, setMobileOpen] = useState(false);
  const [cmdOpen, setCmdOpen] = useState(false);
  const [cmdApps, setCmdApps] = useState<any[]>([]);
  const [cmdQuery, setCmdQuery] = useState("");
  const [searchHits, setSearchHits] = useState<any[]>([]);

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
    if (!cmdOpen) {
      setCmdQuery("");
      setSearchHits([]);
      return;
    }
    api<{ results?: any[] }>("GET", "apps")
      .then((res) => setCmdApps((res.results || []).filter((a) => a.has_pages && a.url)))
      .catch(() => setCmdApps([]));
  }, [cmdOpen]);

  useEffect(() => {
    if (!cmdOpen) return;
    const q = cmdQuery.trim();
    if (q.length < 2) {
      setSearchHits([]);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      api<{ results?: any[] }>("GET", `search?q=${encodeURIComponent(q)}&max_page_size=8`)
        .then((res) => {
          if (!cancelled) setSearchHits(res.results || []);
        })
        .catch(() => {
          if (!cancelled) setSearchHits([]);
        });
    }, 150);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [cmdOpen, cmdQuery]);

  if (hideChrome) {
    return (
      <div className="min-h-dvh bg-background">
        <DevicePairingBar />
        <main className="mx-auto max-w-4xl px-4 py-8 sm:px-6">{children}</main>
      </div>
    );
  }

  const isDataRoute = path === "/data" || path.startsWith("/c/") || path.startsWith("/r/");
  const isActive = (href: string) => {
    const clean = href.slice(1);
    if (clean === "/data") return isDataRoute;
    return clean === path || (clean !== "/" && clean !== "/admin" && path.startsWith(clean + "/"));
  };

  const dataCollections = types.filter((t) => t.name !== "people");

  const navItems = [
    { href: "#/apps", label: "Apps", icon: LayoutGrid },
    { href: "#/ai", label: "AI & Agents", icon: Bot },
    { href: "#/people", label: "People and sharing", icon: Users },
    { href: "#/proposals", label: "Proposals", icon: Inbox, badge: badges.proposals },
    { href: "#/front-door", label: "Remote access", icon: DoorOpen },
    { href: "#/settings", label: "Settings", icon: Settings },
  ];

  const SidebarContent = (
    <div className="flex h-full flex-col">
      <div className="px-4 pt-5 pb-3">
        <a
          href="#/admin"
          onClick={() => setMobileOpen(false)}
          className="block rounded-lg transition-opacity hover:opacity-85"
        >
          <div className="truncate text-base font-semibold tracking-tight text-sidebar-foreground">
            {brandTitle}
          </div>
          <div className="text-xs text-muted-foreground">Admin console</div>
        </a>
      </div>

      <div className="space-y-2 px-3 pb-3">
        <Button
          asChild
          variant="secondary"
          size="sm"
          className="h-9 w-full justify-start gap-2 bg-card/90 px-2.5 text-xs font-medium text-foreground shadow-2xs hover:bg-accent"
        >
          <a href="#/" onClick={() => setMobileOpen(false)}>
            <ArrowLeft className="size-3.5 text-primary" />
            <span>Back to Home Screen</span>
          </a>
        </Button>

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
        <nav aria-label="Admin navigation" className="space-y-1 pb-4">
          <a
            href="#/admin"
            onClick={() => setMobileOpen(false)}
            className={cn(
              "flex items-center gap-2.5 rounded-lg px-2.5 py-2 text-sm font-medium transition-colors",
              isActive("#/admin")
                ? "bg-primary/12 text-primary"
                : "text-sidebar-foreground/80 hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
            )}
          >
            <LayoutDashboard className="size-4 shrink-0" />
            <span>Overview</span>
          </a>

          <a
            href="#/data"
            onClick={() => setMobileOpen(false)}
            className={cn(
              "flex items-center gap-2.5 rounded-lg px-2.5 py-2 text-sm font-medium transition-colors",
              isActive("#/data")
                ? "bg-primary/12 text-primary"
                : "text-sidebar-foreground/80 hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
            )}
          >
            <Database className="size-4 shrink-0" />
            <span>Data &amp; Mesh</span>
          </a>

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
    <div className="min-h-dvh bg-background">
      <DevicePairingBar />

      {/* Mobile Header */}
      <header className="sticky top-0 z-30 flex h-14 items-center justify-between border-b border-border bg-card/90 px-3 backdrop-blur-md md:hidden">
        <Button
          type="button"
          variant="ghost"
          size="icon"
          aria-label="Open admin menu"
          onClick={() => setMobileOpen(true)}
        >
          <Menu className="size-5" />
        </Button>
        <a href="#/admin" className="truncate text-sm font-semibold text-foreground">
          {brandTitle}
          <span className="ml-1.5 text-xs font-normal text-muted-foreground">Admin</span>
        </a>
        <div className="flex items-center gap-1">
          <Button
            asChild
            variant="ghost"
            size="icon"
            aria-label="Home Screen"
          >
            <a href="#/">
              <Home className="size-5" />
            </a>
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            aria-label="Quick jump"
            onClick={() => setCmdOpen(true)}
          >
            <Search className="size-5" />
          </Button>
        </div>
      </header>

      {/* Mobile Drawer */}
      <Sheet open={mobileOpen} onOpenChange={setMobileOpen}>
        <SheetContent side="left" className="w-72 bg-sidebar p-0">
          <SheetHeader className="sr-only">
            <SheetTitle>Admin Navigation</SheetTitle>
          </SheetHeader>
          {SidebarContent}
        </SheetContent>
      </Sheet>

      {/* Desktop Layout */}
      <div className="mx-auto flex min-h-dvh max-w-[1440px]">
        <aside className="sticky top-0 hidden h-dvh w-64 shrink-0 border-r border-sidebar-border bg-sidebar md:block">
          {SidebarContent}
        </aside>
        <main id="main" tabIndex={-1} className="min-w-0 flex-1 px-4 py-6 sm:px-8 sm:py-8">
          <div className="mx-auto max-w-5xl">{children}</div>
        </main>
      </div>

      {/* Command Palette (⌘K) with live FTS5 record search */}
      <CommandDialog open={cmdOpen} onOpenChange={setCmdOpen}>
        <CommandInput
          value={cmdQuery}
          onValueChange={setCmdQuery}
          placeholder="Search household records, apps, or collections…"
        />
        <CommandList>
          <CommandEmpty>No matching records, apps, or actions.</CommandEmpty>
          {searchHits.length > 0 && (
            <>
              <CommandGroup heading="Matching records">
                {searchHits.map((hit) => (
                  <CommandItem
                    key={hit.path}
                    value={`${hit.title} ${hit.collection} ${hit.snippet || ""}`}
                    onSelect={() => {
                      setCmdOpen(false);
                      navigate(`#/r/${hit.collection}/${hit.id}`);
                    }}
                  >
                    <FileText className="mr-2 size-4 shrink-0 text-primary" />
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-sm font-medium">{hit.title}</div>
                      <div className="truncate text-xs text-muted-foreground">
                        {title(hit.collection)}
                        {hit.snippet ? ` · ${hit.snippet}` : ""}
                      </div>
                    </div>
                  </CommandItem>
                ))}
              </CommandGroup>
              <CommandSeparator />
            </>
          )}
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
              Home Screen (Apps)
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/admin"); }}>
              <LayoutDashboard className="mr-2 size-4" />
              Admin Overview
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/data"); }}>
              <Database className="mr-2 size-4" />
              Data &amp; Mesh
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/apps"); }}>
              <LayoutGrid className="mr-2 size-4" />
              Apps &amp; Catalog
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/ai"); }}>
              <Bot className="mr-2 size-4" />
              AI &amp; Agents
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/people"); }}>
              <Users className="mr-2 size-4" />
              People and sharing
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/proposals"); }}>
              <Inbox className="mr-2 size-4" />
              Proposals
            </CommandItem>
            <CommandItem onSelect={() => { setCmdOpen(false); navigate("#/front-door"); }}>
              <DoorOpen className="mr-2 size-4" />
              Front door &amp; remote access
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

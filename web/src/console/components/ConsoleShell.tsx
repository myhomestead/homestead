import { useState, type ReactNode } from "react";
import {
  ArrowLeft,
  Bot,
  Database,
  DoorOpen,
  Home,
  Inbox,
  KeyRound,
  LayoutDashboard,
  LayoutGrid,
  LogOut,
  Menu,
  Search,
  Settings,
  Shield,
  Users,
  Workflow,
} from "lucide-react";
import { homesteadEmblem } from "@/lib/theme";
import { cn } from "@/lib/utils";
import { useHomestead } from "../context/HomesteadContext";
import { CommandPalette } from "./CommandPalette";
import { DevicePairingBar } from "./DevicePairingBar";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Separator } from "@/components/ui/separator";
import { Sheet, SheetContent, SheetHeader, SheetTitle } from "@/components/ui/sheet";
import { ScrollArea } from "@/components/ui/scroll-area";

interface ConsoleShellProps {
  children: ReactNode;
  hideChrome?: boolean;
}

export function ConsoleShell({ children, hideChrome = false }: ConsoleShellProps) {
  const { homestead, capabilities, badges, online, hash, signOut } = useHomestead();
  const [mobileOpen, setMobileOpen] = useState(false);
  const [cmdOpen, setCmdOpen] = useState(false);

  const hasApps = capabilities.features.apps;
  const path = (hash.startsWith("#") ? hash.slice(1) : hash).split("?")[0] || "/";
  const emblem = homesteadEmblem(homestead);
  const homeName = (homestead?.display_name as string) || (hasApps ? "Your Homestead" : "Homebase");

  if (hideChrome) {
    return (
      <div className="min-h-dvh bg-background">
        <DevicePairingBar />
        <main>{children}</main>
      </div>
    );
  }

  const isDataRoute =
    path === "/data" ||
    (!hasApps && (path === "/" || path === "/admin")) ||
    path.startsWith("/c/") ||
    path.startsWith("/r/");
  const isActive = (href: string) => {
    const clean = href.slice(1);
    if (clean === "/data") return isDataRoute;
    return clean === path || (clean !== "/" && clean !== "/admin" && path.startsWith(clean + "/"));
  };

  const navItems = [
    ...(hasApps
      ? [
          { href: "#/admin", label: "Home", icon: LayoutDashboard },
          { href: "#/apps", label: "Apps & Registry", icon: LayoutGrid },
        ]
      : []),
    { href: "#/data", label: "Data", icon: Database },
    { href: "#/automation", label: "Hooks & Actions", icon: Workflow },
    { href: "#/inbox", label: "Review Inbox", icon: Inbox, badge: badges.proposals },
    { href: "#/access", label: "Access & Policy", icon: Shield },
    ...(!hasApps ? [{ href: "#/tokens", label: "API Tokens", icon: KeyRound }] : []),
    ...(hasApps
      ? [{ href: "#/people", label: "People & Invites", icon: Users }]
      : [{ href: "#/users", label: "Users & Auth", icon: Users }]),
    { href: "#/ai", label: "AI & MCP", icon: Bot },
    { href: "#/front-door", label: "Remote Access", icon: DoorOpen },
    { href: "#/settings", label: "Settings", icon: Settings },
  ];

  const SidebarContent = (
    <div className="flex h-full flex-col">
      <div className="px-4 pt-5 pb-3">
        <a
          href={hasApps ? "#/admin" : "#/data"}
          onClick={() => setMobileOpen(false)}
          className="flex items-center gap-2.5 rounded-xl transition-opacity duration-150 hover:opacity-85"
        >
          <span
            aria-hidden="true"
            className="inline-flex size-9 shrink-0 items-center justify-center rounded-xl border border-primary/20 bg-accent text-lg"
          >
            {emblem}
          </span>
          <div className="min-w-0">
            <div className="truncate text-[15px] font-semibold tracking-tight text-sidebar-foreground">
              {homeName}
            </div>
            <div className="text-[13px] text-muted-foreground">
              {hasApps ? "Admin console" : "Homebase AEP backend"}
            </div>
          </div>
        </a>
      </div>

      <div className="space-y-2 px-3 pb-3">
        {hasApps && (
          <Button
            asChild
            variant="secondary"
            size="sm"
            className="h-9 w-full justify-start gap-2 bg-card/90 px-2.5 text-[13px] font-medium text-foreground shadow-2xs hover:bg-accent"
          >
            <a href="#/" onClick={() => setMobileOpen(false)}>
              <ArrowLeft className="size-3.5 text-primary" />
              <span>Back to Home Screen</span>
            </a>
          </Button>
        )}

        <Button
          type="button"
          variant="outline"
          onClick={() => {
            setMobileOpen(false);
            setCmdOpen(true);
          }}
          className="h-9 w-full justify-between bg-card/80 px-2.5 text-[13px] font-normal text-muted-foreground hover:text-foreground"
        >
          <span className="flex items-center gap-2">
            <Search className="size-3.5" />
            Quick jump…
          </span>
          <kbd className="rounded border border-border bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
            ⌘K
          </kbd>
        </Button>
      </div>

      <ScrollArea className="flex-1 px-3">
        <nav aria-label="Admin navigation" className="space-y-0.5 pb-4">
          {navItems.map(({ href, label, icon: Icon, badge }: any) => {
            const active = isActive(href);
            return (
              <a
                key={href}
                href={href}
                onClick={() => setMobileOpen(false)}
                className={cn(
                  "flex items-center gap-2.5 rounded-lg px-2.5 py-2 text-sm font-medium transition-colors duration-150",
                  active
                    ? "bg-primary/12 text-primary"
                    : "text-sidebar-foreground/80 hover:bg-sidebar-accent hover:text-sidebar-accent-foreground",
                )}
              >
                <Icon className="size-4 shrink-0" />
                <span className="truncate">{label}</span>
                {typeof badge === "number" && badge > 0 && (
                  <Badge variant="default" className="ml-auto h-5 min-w-5 justify-center px-1.5 text-[11px]">
                    {badge}
                  </Badge>
                )}
              </a>
            );
          })}
        </nav>
      </ScrollArea>

      <Separator />
      <div className="flex items-center justify-between px-4 py-3 text-[13px]">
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
          className="h-7 gap-1 px-2 text-[13px] text-muted-foreground hover:text-foreground"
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
        <a href="#/admin" className="flex items-center gap-1.5 truncate text-sm font-semibold text-foreground">
          <span aria-hidden="true">{emblem}</span>
          <span className="truncate">{homeName}</span>
          <span className="text-[13px] font-normal text-muted-foreground">Admin</span>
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

      {/* Shared Command Palette (⌘K) with live FTS5 search */}
      <CommandPalette open={cmdOpen} onOpenChange={setCmdOpen} />
    </div>
  );
}

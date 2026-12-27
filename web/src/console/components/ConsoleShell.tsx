import { useState, type ReactNode } from "react";
import {
  Activity,
  Database,
  Inbox,
  KeyRound,
  LogOut,
  Plug,
  Search,
  Settings,
  Shield,
  Users,
  Workflow,
} from "lucide-react";
import { useHomestead } from "../context/HomesteadContext";
import { CommandPalette } from "./CommandPalette";
import { HomesteadMark } from "@/components/shared/homestead-mark";
import { Button } from "@/components/ui/button";
import { Separator } from "@/components/ui/separator";
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarInset,
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarProvider,
  SidebarRail,
  SidebarTrigger,
  useSidebar,
} from "@/components/ui/sidebar";

interface ConsoleShellProps {
  children: ReactNode;
  hideChrome?: boolean;
}

const NAV_ITEMS = [
  { href: "#/data", label: "Data", icon: Database, match: "data" as const },
  { href: "#/automation", label: "Hooks & Actions", icon: Workflow, match: "prefix" as const },
  { href: "#/inbox", label: "Review Inbox", icon: Inbox, match: "prefix" as const, badgeKey: "proposals" as const },
  { href: "#/activity", label: "Agent Activity", icon: Activity, match: "prefix" as const },
  { href: "#/access", label: "Access & Policy", icon: Shield, match: "prefix" as const },
  { href: "#/tokens", label: "API Tokens", icon: KeyRound, match: "prefix" as const },
  { href: "#/users", label: "Users & Auth", icon: Users, match: "prefix" as const },
  { href: "#/integrations", label: "Integrations", icon: Plug, match: "integrations" as const },
  { href: "#/settings", label: "Settings", icon: Settings, match: "prefix" as const },
];

function ConsoleSidebar({ onOpenCmd }: { onOpenCmd: () => void }) {
  const { badges, hash, me, signOut } = useHomestead();
  const { setOpenMobile } = useSidebar();

  const path = (hash.startsWith("#") ? hash.slice(1) : hash).split("?")[0] || "/";

  const isDataRoute =
    path === "/data" ||
    path === "/" ||
    path === "/admin" ||
    path === "/welcome" ||
    path.startsWith("/c/") ||
    path.startsWith("/r/");

  const isIntegrationsRoute = path === "/integrations" || path === "/ai" || path === "/studio";

  const isActive = (item: (typeof NAV_ITEMS)[number]) => {
    if (item.match === "data") return isDataRoute;
    if (item.match === "integrations") return isIntegrationsRoute;
    const clean = item.href.slice(1);
    return clean === path || path.startsWith(clean + "/");
  };

  const operatorLabel =
    (typeof me?.email === "string" && me.email) ||
    (typeof me?.display_name === "string" && me.display_name) ||
    (typeof me?.principal === "string" && me.principal) ||
    "Operator";

  return (
    <Sidebar collapsible="icon">
      <SidebarHeader className="gap-2.5 p-3">
        <a
          href="#/data"
          onClick={() => setOpenMobile(false)}
          className="flex items-center gap-2.5 rounded-md px-1 py-0.5 transition-opacity hover:opacity-85 group-data-[collapsible=icon]:justify-center group-data-[collapsible=icon]:px-0"
        >
          <HomesteadMark />
          <div className="min-w-0 leading-tight group-data-[collapsible=icon]:hidden">
            <div className="truncate text-sm font-semibold tracking-tight text-sidebar-foreground">
              Homestead
            </div>
            <div className="text-xs text-muted-foreground">Console</div>
          </div>
        </a>

        <Button
          type="button"
          variant="outline"
          size="sm"
          onClick={() => {
            setOpenMobile(false);
            onOpenCmd();
          }}
          className="h-8 w-full justify-between bg-card px-2.5 text-xs font-normal text-muted-foreground shadow-none hover:text-foreground group-data-[collapsible=icon]:size-8 group-data-[collapsible=icon]:justify-center group-data-[collapsible=icon]:px-0"
          aria-label="Search or jump to section"
        >
          <span className="flex items-center gap-2">
            <Search className="size-3.5 shrink-0" />
            <span className="group-data-[collapsible=icon]:hidden">Search…</span>
          </span>
          <kbd className="rounded border border-border bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground group-data-[collapsible=icon]:hidden">
            ⌘K
          </kbd>
        </Button>
      </SidebarHeader>

      <SidebarContent>
        <SidebarGroup>
          <SidebarGroupLabel>Workspace</SidebarGroupLabel>
          <SidebarGroupContent>
            <SidebarMenu>
              {NAV_ITEMS.map((item) => {
                const Icon = item.icon;
                const active = isActive(item);
                const badgeCount = item.badgeKey ? badges[item.badgeKey] : 0;
                return (
                  <SidebarMenuItem key={item.href}>
                    <SidebarMenuButton
                      asChild
                      isActive={active}
                      tooltip={item.label}
                      className={
                        active
                          ? "bg-accent text-accent-foreground font-medium hover:bg-accent hover:text-accent-foreground"
                          : undefined
                      }
                    >
                      <a href={item.href} onClick={() => setOpenMobile(false)}>
                        <Icon />
                        <span>{item.label}</span>
                      </a>
                    </SidebarMenuButton>
                    {badgeCount > 0 && (
                      <SidebarMenuBadge className="rounded bg-primary/15 px-1.5 font-mono text-[11px] text-primary">
                        {badgeCount}
                      </SidebarMenuBadge>
                    )}
                  </SidebarMenuItem>
                );
              })}
            </SidebarMenu>
          </SidebarGroupContent>
        </SidebarGroup>
      </SidebarContent>

      <Separator />
      <SidebarFooter className="p-2.5">
        <div className="flex items-center justify-between gap-2 px-1 group-data-[collapsible=icon]:justify-center group-data-[collapsible=icon]:px-0">
          <span
            title={operatorLabel}
            className="truncate font-mono text-xs text-muted-foreground group-data-[collapsible=icon]:hidden"
          >
            {operatorLabel}
          </span>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={signOut}
            className="h-7 shrink-0 gap-1.5 px-2 text-xs text-muted-foreground hover:text-foreground group-data-[collapsible=icon]:size-8 group-data-[collapsible=icon]:px-0"
            aria-label="Sign out"
          >
            <LogOut className="size-3.5" />
            <span className="group-data-[collapsible=icon]:hidden">Sign out</span>
          </Button>
        </div>
      </SidebarFooter>
      <SidebarRail />
    </Sidebar>
  );
}

export function ConsoleShell({ children, hideChrome = false }: ConsoleShellProps) {
  const [cmdOpen, setCmdOpen] = useState(false);

  if (hideChrome) {
    return (
      <div className="min-h-dvh bg-background">
        <main>{children}</main>
      </div>
    );
  }

  return (
    <SidebarProvider>
      <a
        href="#main"
        className="sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-50 focus:rounded-md focus:bg-primary focus:px-3 focus:py-1.5 focus:text-xs focus:font-medium focus:text-primary-foreground"
      >
        Skip to content
      </a>

      <ConsoleSidebar onOpenCmd={() => setCmdOpen(true)} />

      <SidebarInset className="min-w-0">
        <header className="sticky top-0 z-20 flex h-12 shrink-0 items-center justify-between gap-2 border-b border-border bg-background/95 px-3 backdrop-blur-xs sm:px-4 md:hidden">
          <div className="flex items-center gap-2">
            <SidebarTrigger />
            <Separator orientation="vertical" className="h-4" />
            <a href="#/data" className="flex items-center gap-2 text-sm font-semibold text-foreground">
              <HomesteadMark className="size-6" />
              <span>Homestead</span>
            </a>
          </div>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="size-8"
            aria-label="Search"
            onClick={() => setCmdOpen(true)}
          >
            <Search className="size-4" />
          </Button>
        </header>

        <main id="main" tabIndex={-1} className="min-w-0 flex-1 px-4 py-6 sm:px-8 sm:py-7">
          <div className="mx-auto max-w-6xl">{children}</div>
        </main>
      </SidebarInset>

      <CommandPalette open={cmdOpen} onOpenChange={setCmdOpen} />
    </SidebarProvider>
  );
}

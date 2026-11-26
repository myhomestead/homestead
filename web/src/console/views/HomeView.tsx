import { useCallback, useEffect, useState } from "react";
import {
  ArrowUpRight,
  CheckCircle2,
  Circle,
  Inbox,
  LayoutGrid,
  Plus,
  Sparkles,
} from "lucide-react";
import { api } from "@/lib/api";
import { collectionIcon, personInitials, timeOfDayGreeting, title, when, words } from "@/lib/format";
import { homesteadEmblem } from "@/lib/theme";
import { useHomestead } from "../context/HomesteadContext";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Avatar, AvatarFallback } from "@/components/ui/avatar";
import { Skeleton } from "@/components/ui/skeleton";
import { EmptyState } from "@/components/shared/empty-state";
import { AppIcon } from "../components/AppIcon";
import { PwaInstallBanner } from "../components/PwaInstallBanner";

export function HomeView() {
  const { homestead, me, types, recentActivity } = useHomestead();
  const [loading, setLoading] = useState(true);
  const [data, setData] = useState<any>(null);
  const [checklistHidden, setChecklistHidden] = useState(() => {
    try {
      return localStorage.getItem("homestead.checklist.dismissed") === "1";
    } catch {
      return false;
    }
  });

  const load = useCallback(async () => {
    const [stats, proposals, backupSettings, examples, appsRes, tasksRes, peopleRes, runsRes] =
      await Promise.all([
        api<any>("GET", "homestead/stats").catch(() => null),
        api<any>("GET", "proposals?state=open").catch(() => ({ results: [] })),
        api<any>("GET", "homestead/backup-settings").catch(() => null),
        api<any>("GET", "examples").catch(() => ({ results: [] })),
        api<any>("GET", "apps").catch(() => ({ results: [] })),
        api<any>("GET", "agent-tasks?state=open").catch(() => ({ agent_tasks: [] })),
        api<any>("GET", "people?max_page_size=20").catch(() => ({ results: [] })),
        api<any>("GET", "agent-runs").catch(() => ({ agent_runs: [] })),
      ]);
    setData({
      stats,
      proposals: proposals?.results || [],
      backupSettings,
      examples: examples?.results || [],
      apps: appsRes?.results || [],
      openTasks: Array.isArray(tasksRes?.agent_tasks) ? tasksRes.agent_tasks : tasksRes?.results || [],
      people: peopleRes?.results || [],
      activeRuns: (Array.isArray(runsRes?.agent_runs) ? runsRes.agent_runs : runsRes?.results || [])
        .filter((r: any) => r.state === "running" || r.state === "queued")
        .slice(0, 3),
    });
    setLoading(false);
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  if (loading || !data) {
    return (
      <div className="space-y-6">
        <div className="space-y-2">
          <Skeleton className="h-4 w-32" />
          <Skeleton className="h-8 w-64" />
        </div>
        <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
          <Skeleton className="h-32 rounded-xl" />
          <Skeleton className="h-32 rounded-xl" />
          <Skeleton className="h-32 rounded-xl" />
        </div>
      </div>
    );
  }

  const safeStats = data.stats || { collections: {}, apps: data.apps.length, files: 0 };
  const launchable = data.apps.filter((a: any) => a.has_pages && a.url);
  const whoName = me?.display_name || (me?.principal || "").replace(/^people\//, "");

  const remoteAccess = homestead?.remote_access as string | undefined;
  const reachMap: Record<string, string> = {
    local: "on this network only",
    lan_https: `on home Wi-Fi over HTTPS${homestead?.lan_https_origin ? ` (${homestead.lan_https_origin})` : ""}`,
    tailscale: `on this network and through Tailscale${homestead?.tailscale_origin ? ` (${homestead.tailscale_origin})` : ""}`,
    relay: "anywhere, through the front door",
  };
  const reachText =
    remoteAccess === "local" && homestead?.lan_origin
      ? `Reachable on home Wi-Fi at ${homestead.lan_origin}.`
      : `Reachable ${reachMap[remoteAccess || "local"] || ""}.`;

  const hasRemote =
    remoteAccess === "lan_https" ||
    remoteAccess === "tailscale" ||
    (remoteAccess === "relay" && Boolean((homestead?.front_door as any)?.origin));
  const hasBackupKey = Boolean(data.backupSettings?.recovery_key_set);
  const peopleCount = safeStats.collections?.people || data.people.length || 0;
  const appsCount = safeStats.apps || 0;
  const hasFamily = peopleCount > 1;
  const hasApps = appsCount > 0;
  const allDone = hasRemote && hasBackupKey && hasFamily && hasApps;
  const emblem = homesteadEmblem(homestead);
  const homeName = (homestead?.display_name as string) || "Your Homestead";

  return (
    <div className="space-y-8">
      {/* Overview Header */}
      <div className="flex flex-col gap-4 sm:flex-row sm:items-end sm:justify-between">
        <div className="space-y-1.5">
          {whoName && (
            <p className="text-sm text-muted-foreground">
              {timeOfDayGreeting()}, {whoName}
            </p>
          )}
          <h1 className="flex items-center gap-2.5 text-[1.75rem] leading-[1.15] font-semibold tracking-[-0.025em] text-foreground sm:text-[2rem]">
            <span aria-hidden="true">{emblem}</span>
            <span>{homeName}</span>
          </h1>
          <p className="text-[15px] text-muted-foreground">
            {reachText}{" "}
            <span className="tabular-nums">
              {appsCount} {appsCount === 1 ? "app" : "apps"} · {safeStats.files ?? 0}{" "}
              {(safeStats.files ?? 0) === 1 ? "file" : "files"}
            </span>
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button asChild>
            <a href="#/studio">
              <Sparkles className="mr-1.5 size-4" />
              App Studio
            </a>
          </Button>
          <Button asChild variant="outline">
            <a href="#/apps">
              <LayoutGrid className="mr-1.5 size-4" />
              Browse apps
            </a>
          </Button>
        </div>
      </div>

      {/* Household Members Strip */}
      {data.people.length > 0 && (
        <div className="flex flex-wrap items-center gap-2" aria-label="Household members">
          {data.people.slice(0, 8).map((p: any) => (
            <a
              key={p.id}
              href={`#/people/${p.id}`}
              className="inline-flex items-center gap-2 rounded-full border border-border bg-card py-1 pr-3.5 pl-1.5 text-[13px] font-medium text-foreground shadow-2xs transition-[border-color,background-color] duration-150 hover:border-primary/40 hover:bg-accent/40"
            >
              <Avatar className="size-6">
                <AvatarFallback className="bg-primary/15 text-[11px] font-semibold text-primary">
                  {personInitials(p.display_name || p.id)}
                </AvatarFallback>
              </Avatar>
              <span>{p.display_name || p.id}</span>
            </a>
          ))}
          <a
            href="#/people"
            className="inline-flex items-center gap-1 rounded-full border border-dashed border-border bg-transparent px-3.5 py-1.5 text-[13px] font-medium text-muted-foreground transition-[border-color,color] duration-150 hover:border-primary/40 hover:text-foreground"
          >
            <Plus className="size-3.5" />
            Invite
          </a>
        </div>
      )}

      <PwaInstallBanner />

      {/* Action Banners */}
      {(data.proposals.length > 0 || data.openTasks.length > 0) && (
        <div className="space-y-2.5">
          {data.proposals.length > 0 && (
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-primary/25 bg-accent/50 px-4 py-3 text-sm">
              <div className="flex items-center gap-2.5">
                <Inbox className="size-4 text-primary" />
                <span>
                  <strong className="font-semibold">{data.proposals.length}</strong> suggested{" "}
                  {data.proposals.length === 1 ? "change is" : "changes are"} waiting for you.
                </span>
              </div>
              <Button size="sm" asChild>
                <a href="#/proposals">Review</a>
              </Button>
            </div>
          )}
          {data.openTasks.length > 0 && (
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-border bg-card px-4 py-3 text-sm">
              <div className="flex items-center gap-2.5">
                <Sparkles className="size-4 text-primary" />
                <span>
                  <strong className="font-semibold">{data.openTasks.length}</strong>{" "}
                  {data.openTasks.length === 1 ? "task is" : "tasks are"} waiting for your AI assistant.
                </span>
              </div>
              <Button size="sm" variant="outline" asChild>
                <a href="#/proposals">Open tasks</a>
              </Button>
            </div>
          )}
        </div>
      )}

      {/* Active AI runs */}
      {data.activeRuns.length > 0 && (
        <section className="space-y-3">
          <h2 className="text-lg font-semibold tracking-tight">Your AI assistant is working</h2>
          <div className="grid gap-3">
            {data.activeRuns.map((run: any) => (
              <Card key={run.id}>
                <CardContent className="flex flex-wrap items-center justify-between gap-3 py-4">
                  <div>
                    <div className="font-medium text-foreground">{run.title || run.goal || "AI Run"}</div>
                    <p className="text-xs text-muted-foreground">Status: {run.state}</p>
                  </div>
                  <Button size="sm" variant="outline" asChild>
                    <a href={`#/studio/${run.id}`}>View progress</a>
                  </Button>
                </CardContent>
              </Card>
            ))}
          </div>
        </section>
      )}

      {/* Get Started Checklist */}
      {!checklistHidden && !allDone && (
        <Card>
          <CardHeader className="flex flex-row items-center justify-between space-y-0 pb-3">
            <div>
              <CardTitle className="text-base">Get started</CardTitle>
              <CardDescription>Finish setting up your family's Homestead</CardDescription>
            </div>
            <div className="flex items-center gap-2">
              <Button size="sm" variant="outline" asChild>
                <a href="#/welcome">Open setup wizard</a>
              </Button>
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  try {
                    localStorage.setItem("homestead.checklist.dismissed", "1");
                  } catch {
                    // ignore
                  }
                  setChecklistHidden(true);
                }}
              >
                Hide
              </Button>
            </div>
          </CardHeader>
          <CardContent className="divide-y divide-border">
            {[
              {
                done: hasBackupKey,
                title: "Encrypted backups",
                detail: hasBackupKey
                  ? `Saving to ${data.backupSettings?.folder || "default folder"} (choose iCloud Drive or Dropbox in Settings for off-site copies).`
                  : "Create a recovery key in Settings to turn on daily encrypted backups.",
                cta: (
                  <Button size="sm" variant="outline" asChild>
                    <a href="#/settings?tab=backups">Backup settings</a>
                  </Button>
                ),
              },
              {
                done: hasRemote,
                title: "Reach from phones and anywhere",
                detail: hasRemote
                  ? `Open at ${(homestead?.front_door as any)?.origin || homestead?.tailscale_origin || homestead?.lan_https_origin || "Home Wi-Fi HTTPS"}.`
                  : "Set up Home Wi-Fi HTTPS, Tailscale, or a front door so your family's phones and invited guests can connect.",
                cta: (
                  <Button size="sm" variant={hasRemote ? "outline" : "default"} asChild>
                    <a href="#/front-door">{hasRemote ? "Manage" : "Set up remote access"}</a>
                  </Button>
                ),
              },
              {
                done: hasFamily,
                title: "Add your family",
                detail: hasFamily
                  ? `${peopleCount} people added.`
                  : "Add family members and scan a QR code on their phones to sign them in.",
                cta: (
                  <Button size="sm" variant="outline" asChild>
                    <a href="#/people">People</a>
                  </Button>
                ),
              },
              {
                done: hasApps,
                title: "Add starter apps",
                detail: hasApps
                  ? `${appsCount} app${appsCount === 1 ? "" : "s"} installed.`
                  : "Pick ready-made family apps or craft a custom one in App Studio.",
                cta: (
                  <Button size="sm" variant="outline" asChild>
                    <a href="#/apps">Browse apps</a>
                  </Button>
                ),
              },
            ].map((row) => (
              <div key={row.title} className="flex flex-col gap-3 py-3.5 first:pt-1 last:pb-1 sm:flex-row sm:items-center sm:justify-between">
                <div className="flex items-start gap-3">
                  {row.done ? (
                    <CheckCircle2 className="mt-0.5 size-4 shrink-0 text-ok" />
                  ) : (
                    <Circle className="mt-0.5 size-4 shrink-0 text-muted-foreground/50" />
                  )}
                  <div>
                    <div className="text-sm font-medium text-foreground">{row.title}</div>
                    <p className="text-[13px] text-muted-foreground">{row.detail}</p>
                  </div>
                </div>
                <div className="shrink-0">{row.cta}</div>
              </div>
            ))}
          </CardContent>
        </Card>
      )}

      {/* Your Apps */}
      <section className="space-y-3.5">
        <div className="flex items-center justify-between">
          <h2 className="text-lg font-semibold tracking-tight">Your apps</h2>
          <a href="#/apps" className="text-sm font-medium text-primary hover:underline">
            Manage all →
          </a>
        </div>
        {launchable.length > 0 ? (
          <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
            {launchable.map((a: any) => (
              <div
                key={a.id}
                className="group flex flex-col justify-between gap-4 rounded-2xl border border-border bg-card p-5 transition-[border-color,box-shadow,transform] duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] hover:-translate-y-0.5 hover:border-primary/40 hover:shadow-sm"
              >
                <div className="flex items-start gap-3.5">
                  <AppIcon app={a} size="md" />
                  <div className="min-w-0">
                    <div className="truncate text-[15px] font-semibold text-foreground">
                      {a.display_name || a.id}
                    </div>
                    {a.description && (
                      <p className="mt-1 line-clamp-2 text-[13px] leading-snug text-muted-foreground">
                        {a.description}
                      </p>
                    )}
                  </div>
                </div>
                <div className="flex items-center justify-between gap-3 border-t border-border/70 pt-3">
                  <Button size="sm" asChild>
                    <a href={a.url}>Open</a>
                  </Button>
                  <a
                    href={`#/apps/${a.id}`}
                    className="text-[13px] font-medium text-muted-foreground transition-colors duration-150 hover:text-foreground"
                  >
                    Manage
                  </a>
                </div>
              </div>
            ))}
          </div>
        ) : (
          <EmptyState
            artwork="apps"
            title="No apps installed yet"
            detail="Add a ready-made app from the catalog or design a custom one in App Studio."
            action={
              <Button asChild>
                <a href="#/apps">Explore apps</a>
              </Button>
            }
          />
        )}
      </section>

      {/* Your Data Collections */}
      <section className="space-y-3.5">
        <div className="flex items-center justify-between">
          <h2 className="text-lg font-semibold tracking-tight">Your data</h2>
          <a href="#/data" className="text-sm font-medium text-primary hover:underline">
            Explore all →
          </a>
        </div>
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4">
          {types.map((t) => (
            <a
              key={t.name}
              href={`#/c/${t.name}`}
              className="group rounded-2xl border border-border bg-card p-4 transition-[border-color,box-shadow,transform] duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] hover:-translate-y-0.5 hover:border-primary/40 hover:shadow-xs"
            >
              <div className="flex items-center justify-between">
                <span className="text-2xl font-semibold tracking-tight text-foreground tabular-nums">
                  {safeStats.collections?.[t.name] ?? 0}
                </span>
                <span className="text-xl" aria-hidden="true">
                  {collectionIcon(t.name)}
                </span>
              </div>
              <div className="mt-2 flex items-center justify-between text-sm font-medium text-muted-foreground transition-colors duration-150 group-hover:text-foreground">
                <span className="truncate">{title(t.name)}</span>
                <ArrowUpRight className="size-3.5 opacity-0 transition-opacity duration-150 group-hover:opacity-100" />
              </div>
            </a>
          ))}
        </div>
      </section>

      {/* Recent Activity */}
      {recentActivity.length > 0 && (
        <section className="space-y-3.5">
          <h2 className="text-lg font-semibold tracking-tight">Recent activity</h2>
          <Card>
            <CardContent className="divide-y divide-border py-1">
              {recentActivity.slice(0, 5).map((ev, idx) => (
                <div key={`${ev.collection}-${ev.id}-${idx}`} className="flex items-center justify-between gap-3 py-3 text-sm">
                  <div className="flex min-w-0 items-center gap-2.5">
                    <span aria-hidden="true">{collectionIcon(ev.collection)}</span>
                    {ev.kind === "removed" ? (
                      <span className="truncate text-muted-foreground">
                        {ev.label
                          ? `Removed "${ev.label}" from ${words(ev.collection || "data")}`
                          : `Removed item in ${words(ev.collection || "data")}`}
                      </span>
                    ) : (
                      <a
                        href={ev.collection && ev.id ? `#/r/${ev.collection}/${ev.id}` : `#/c/${ev.collection}`}
                        className="truncate font-medium text-foreground hover:text-primary hover:underline"
                      >
                        {ev.label
                          ? `${ev.label} · ${words(ev.collection || "record")}`
                          : `Updated ${words(ev.collection || "record")}`}
                        {ev.actor && (
                          <span className="ml-1.5 font-normal text-muted-foreground">
                            by {ev.actor}
                          </span>
                        )}
                      </a>
                    )}
                  </div>
                  <span className="shrink-0 text-[13px] text-muted-foreground tabular-nums">
                    {when(ev.time)}
                  </span>
                </div>
              ))}
            </CardContent>
          </Card>
        </section>
      )}
    </div>
  );
}

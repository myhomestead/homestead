import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ChevronDown,
  Copy,
  ExternalLink,
  FolderUp,
  Play,
  Search,
  Sparkles,
  WifiOff,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { title, when, words } from "@/lib/format";
import { cn } from "@/lib/utils";
import { useHomestead } from "../context/HomesteadContext";
import { AppIcon } from "../components/AppIcon";
import { InstallCard, readBundle } from "../components/InstallCard";
import { WishForAppCard, promptForAgentTask } from "../components/WishForAppCard";
import { EmptyState } from "@/components/shared/empty-state";
import { PageHeader } from "@/components/shared/page-header";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

export function installedAppAdvisory(
  app: any,
  regById: Map<string, any>,
  allAdvisories: any[],
): any | null {
  const fromReg = regById.get(app.id)?.advisory;
  if (fromReg) return fromReg;
  const list = Array.isArray(allAdvisories) ? allAdvisories : [];
  return (
    list.find((adv) => {
      if (adv.app_id !== app.id) return false;
      const patterns = [
        ...(Array.isArray(adv.versions) ? adv.versions : []),
        ...(adv.version ? [adv.version] : []),
      ];
      if (!patterns.length) return true;
      return patterns.some((p: string) => p === "*" || p === "all" || p === app.version);
    }) || null
  );
}

function taskKindLabel(kind?: string): string {
  const map: Record<string, string> = {
    build_app: "Build app",
    change_app: "Change app",
    remix_app: "Remix app",
    mesh_schemas: "Connect apps",
    schema_migration: "Schema migration",
    custom: "Request",
  };
  return (kind && map[kind]) || words(String(kind || "task"));
}

async function copyToClipboard(text: string, label = "Copied to clipboard") {
  try {
    await navigator.clipboard.writeText(text);
    toast.success(label);
  } catch {
    window.prompt("Copy this:", text);
  }
}

function InlineAgentTasksCard() {
  const { me, navigate } = useHomestead();
  const isAdmin = me?.role === "admin";
  const [kind, setKind] = useState("build_app");
  const [taskTitle, setTaskTitle] = useState("");
  const [detail, setDetail] = useState("");
  const [saving, setSaving] = useState(false);
  const [created, setCreated] = useState<any>(null);
  const [tasks, setTasks] = useState<any[]>([]);

  const loadTasks = useCallback(async () => {
    const res = await api("GET", "agent-tasks").catch(() => ({ agent_tasks: [] }));
    const all = Array.isArray(res.agent_tasks) ? res.agent_tasks : res.results || [];
    setTasks(all.filter((t: any) => t.state === "open" || t.state === "claimed"));
  }, []);

  useEffect(() => {
    loadTasks();
  }, [loadTasks]);

  const handleAddTask = async () => {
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
      await loadTasks();
    } catch (err: any) {
      toast.error(err?.message || "Could not add task");
    } finally {
      setSaving(false);
    }
  };

  const handleDismiss = async (task: any) => {
    try {
      await api("POST", `agent-tasks/${encodeURIComponent(task.id)}:dismiss`, {});
      toast.success("Task dismissed");
      await loadTasks();
    } catch (err: any) {
      toast.error(err?.message || "Could not dismiss task");
    }
  };

  return (
    <Card>
      <CardHeader className="pb-3">
        <CardDescription>
          Describe what you want in plain English, then hand it off to your connected AI assistant
          (Claude, ChatGPT, Gemini, or Cursor) over MCP.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-4">
        <div className="grid gap-3 sm:grid-cols-2">
          <div className="space-y-1.5">
            <Label htmlFor="apps-task-kind">What would you like help with?</Label>
            <Select value={kind} onValueChange={setKind}>
              <SelectTrigger id="apps-task-kind" className="w-full">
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
            <Label htmlFor="apps-task-title">Request</Label>
            <Input
              id="apps-task-title"
              value={taskTitle}
              onChange={(e) => setTaskTitle(e.target.value)}
              placeholder='e.g. "Build a family recipe book" or "Connect MealPlanner to GroceryGo"'
            />
          </div>
        </div>
        <div className="space-y-1.5">
          <Label htmlFor="apps-task-detail">Extra details (optional)</Label>
          <Textarea
            id="apps-task-detail"
            value={detail}
            onChange={(e) => setDetail(e.target.value)}
            placeholder="Optional details (what fields, pages, or connections you want)…"
            rows={3}
          />
        </div>
        <div>
          <Button type="button" disabled={saving} onClick={handleAddTask}>
            {saving ? "Adding…" : "Add task"}
          </Button>
        </div>

        {created && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-primary/25 bg-accent/50 px-3 py-2.5 text-sm">
            <span>Added &ldquo;{created.title}&rdquo; to your assistant&apos;s task queue.</span>
            <div className="flex flex-wrap gap-2">
              <Button
                type="button"
                size="sm"
                onClick={() =>
                  copyToClipboard(promptForAgentTask(created), "Prompt copied to clipboard")
                }
              >
                <Copy className="mr-1.5 size-3.5" />
                Copy prompt for your assistant
              </Button>
            </div>
          </div>
        )}

        <div className="space-y-2 pt-2">
          {tasks.length === 0 ? (
            <p className="text-sm text-muted-foreground">
              No open tasks right now. Add a request above and hand it off to your AI assistant.
            </p>
          ) : (
            tasks.map((t) => (
              <div
                key={t.id}
                className="flex flex-col gap-3 rounded-lg border border-border bg-muted/20 p-3 sm:flex-row sm:items-start sm:justify-between"
              >
                <div className="space-y-1 min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <Badge variant={t.kind === "schema_migration" ? "destructive" : "secondary"}>
                      {taskKindLabel(t.kind)}
                    </Badge>
                    <span className="font-medium text-sm text-foreground">{t.title}</span>
                  </div>
                  {t.detail && (
                    <p className="text-xs text-muted-foreground whitespace-pre-wrap">{t.detail}</p>
                  )}
                  <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                    <Badge variant="outline">
                      {t.state === "claimed"
                        ? `In progress (${t.claimed_by || "assistant"})`
                        : "Waiting"}
                    </Badge>
                    <span>Asked by {String(t.created_by || "").replace("people/", "")}</span>
                    {t.create_time && <span>{when(t.create_time)}</span>}
                  </div>
                </div>
                <div className="flex flex-wrap gap-2 shrink-0">
                  <Button
                    type="button"
                    size="sm"
                    onClick={() =>
                      copyToClipboard(promptForAgentTask(t), "Prompt copied to clipboard")
                    }
                  >
                    <Copy className="mr-1.5 size-3.5" />
                    Copy prompt for your assistant
                  </Button>
                  {isAdmin && (
                    <Button
                      type="button"
                      size="sm"
                      variant="destructive"
                      onClick={() => handleDismiss(t)}
                    >
                      Dismiss
                    </Button>
                  )}
                </div>
              </div>
            ))
          )}
        </div>
      </CardContent>
    </Card>
  );
}

export function AppsView() {
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [apps, setApps] = useState<any[]>([]);
  const [registryRes, setRegistryRes] = useState<any>({
    apps: [],
    advisories: [],
    sources: [],
    offline: false,
  });

  // Catalog search / filter state
  const [queryText, setQueryText] = useState("");
  const [selectedCategory, setSelectedCategory] = useState("all");

  // Registry preview state
  const [registryPreview, setRegistryPreview] = useState<{
    entryId: string;
    loading: boolean;
    preview?: any;
    error?: string;
  } | null>(null);
  const registryPreviewRef = useRef<HTMLDivElement>(null);

  // Folder install state
  const [folderState, setFolderState] = useState<{
    loading: boolean;
    preview?: any;
    files?: Record<string, string>;
    error?: string;
  }>({ loading: false });

  const loadData = useCallback(async () => {
    setError("");
    try {
      const [appsRes, regRes] = await Promise.all([
        api("GET", "apps"),
        api("GET", "registry").catch(() => ({
          apps: [],
          advisories: [],
          sources: [],
          offline: true,
        })),
      ]);
      setApps(appsRes.results || []);
      setRegistryRes(regRes || { apps: [], advisories: [], sources: [], offline: true });
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadData();
  }, [loadData]);

  const registryApps: any[] = useMemo(
    () => (Array.isArray(registryRes.apps) ? registryRes.apps : []),
    [registryRes],
  );
  const registryAdvisories: any[] = useMemo(
    () => (Array.isArray(registryRes.advisories) ? registryRes.advisories : []),
    [registryRes],
  );
  const regById = useMemo(
    () => new Map(registryApps.map((r) => [r.id, r])),
    [registryApps],
  );

  const installedApps = apps;

  const activeAdvisories = useMemo(
    () =>
      installedApps
        .map((a) => ({
          app: a,
          advisory: installedAppAdvisory(a, regById, registryAdvisories),
        }))
        .filter((x) => Boolean(x.advisory)),
    [installedApps, regById, registryAdvisories],
  );

  const categories = useMemo(
    () =>
      Array.from(
        new Set(
          registryApps
            .map((r) => String(r.category || "").trim().toLowerCase())
            .filter(Boolean),
        ),
      ).sort(),
    [registryApps],
  );

  const filteredCatalog = useMemo(() => {
    const q = queryText.trim().toLowerCase();
    return registryApps.filter((entry) => {
      if (
        selectedCategory !== "all" &&
        String(entry.category || "").toLowerCase() !== selectedCategory
      ) {
        return false;
      }
      if (!q) return true;
      const haystack = [
        entry.display_name,
        entry.id,
        entry.summary,
        entry.author,
        entry.category,
        ...(entry.tags || []),
        ...(entry.collections || []),
      ]
        .filter(Boolean)
        .join(" ")
        .toLowerCase();
      return haystack.includes(q);
    });
  }, [registryApps, selectedCategory, queryText]);

  const openRegistryPreview = async (entryId: string) => {
    setRegistryPreview({ entryId, loading: true });
    setTimeout(() => {
      registryPreviewRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
    }, 50);
    try {
      const preview = await api("POST", `registry/${encodeURIComponent(entryId)}:preview`, {});
      setRegistryPreview({ entryId, loading: false, preview });
    } catch (err: any) {
      setRegistryPreview({ entryId, loading: false, error: err?.message || String(err) });
    }
  };

  const handleFolderPick = async (fileList: FileList | null) => {
    if (!fileList || fileList.length === 0) return;
    setFolderState({ loading: true });
    try {
      const files = await readBundle(fileList);
      const preview = await api("POST", "apps:previewInstall", { files });
      setFolderState({ loading: false, preview, files });
    } catch (err: any) {
      setFolderState({ loading: false, error: err?.message || String(err) });
    }
  };

  const [advancedOpen, setAdvancedOpen] = useState(false);

  if (loading) {
    return (
      <div className="space-y-6">
        <PageHeader title="Apps" />
        <Skeleton className="h-36 w-full rounded-xl" />
        <Skeleton className="h-48 w-full rounded-xl" />
      </div>
    );
  }

  return (
    <div className="space-y-8">
      <PageHeader
        title="Apps"
        actions={
          <Button asChild>
            <a href="#/studio?mode=build">
              <Sparkles className="mr-1.5 size-4" />
              Build an app with AI
            </a>
          </Button>
        }
      />

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {/* Prominent advisory warning banners for installed apps */}
      {activeAdvisories.length > 0 && (
        <div className="space-y-3">
          {activeAdvisories.map(({ app, advisory }) => (
            <Alert
              key={app.id}
              className="border-amber-500/40 bg-amber-500/10 text-amber-950 dark:text-amber-200"
            >
              <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
              <AlertTitle>
                Registry notice for {app.display_name}
                {app.version ? ` (${app.version})` : ""}
              </AlertTitle>
              <AlertDescription className="mt-1 space-y-2 text-amber-900/90 dark:text-amber-200/90">
                <p>{advisory.summary || "This app version has an active advisory."}</p>
                <p className="text-xs opacity-90">
                  Your family&apos;s records are untouched. You can inspect, undo recent changes, or
                  uninstall this app.
                </p>
                <div className="flex flex-wrap gap-2 pt-1">
                  {advisory.url && String(advisory.url).startsWith("https://") && (
                    <Button asChild size="sm" variant="outline">
                      <a href={advisory.url} target="_blank" rel="noopener noreferrer">
                        Read notice
                        <ExternalLink className="ml-1.5 size-3.5" />
                      </a>
                    </Button>
                  )}
                  <Button asChild size="sm">
                    <a href={`#/apps/${encodeURIComponent(app.id)}`}>Review or uninstall</a>
                  </Button>
                </div>
              </AlertDescription>
            </Alert>
          ))}
        </div>
      )}

      {/* Installed apps */}
      <section className="space-y-3">
        <h2 className="text-lg font-semibold tracking-tight">Installed apps</h2>
        {installedApps.length > 0 ? (
          <div className="divide-y divide-border rounded-2xl border border-border bg-card">
            {installedApps.map((a) => {
              const reg = regById.get(a.id);
              const isRemix = Boolean(a.remixed_from?.app_id);
              const adv = installedAppAdvisory(a, regById, registryAdvisories);
              return (
                <div
                  key={a.id}
                  className="flex flex-col gap-3 p-4 sm:flex-row sm:items-center sm:justify-between sm:gap-4"
                >
                  <div className="flex min-w-0 flex-1 items-start gap-3.5">
                    <AppIcon app={a} size="sm" className="mt-0.5" />
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <a
                          href={`#/apps/${encodeURIComponent(a.id)}`}
                          className="text-[15px] font-semibold text-foreground underline-offset-4 hover:text-primary hover:underline"
                        >
                          {a.display_name}
                        </a>
                        <span className="text-[13px] text-muted-foreground tabular-nums">
                          {a.version ? `v${a.version}` : "Token only"}
                        </span>
                        {isRemix && (
                          <span className="text-[13px] text-muted-foreground">
                            · Remixed from {a.remixed_from.app_id}
                          </span>
                        )}
                        {!isRemix && reg?.update_available && (
                          <span className="text-[13px] font-medium text-primary">
                            · {reg.version} available
                          </span>
                        )}
                        {adv && <Badge variant="destructive">Notice</Badge>}
                      </div>
                      {a.description && (
                        <p className="mt-0.5 line-clamp-1 text-sm text-muted-foreground">
                          {a.description}
                        </p>
                      )}
                    </div>
                  </div>
                  <div className="flex shrink-0 flex-wrap items-center gap-2 sm:flex-nowrap">
                    {!isRemix && reg?.update_available && (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        onClick={() => openRegistryPreview(a.id)}
                      >
                        Update
                      </Button>
                    )}
                    {a.version && (
                      <Button asChild size="sm" variant="outline">
                        <a href={`#/studio?mode=change&app=${encodeURIComponent(a.id)}`}>
                          Customize
                        </a>
                      </Button>
                    )}
                    {a.has_pages && a.url && (
                      <Button asChild size="sm">
                        <a href={a.url}>Open</a>
                      </Button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        ) : (
          <EmptyState
            artwork="apps"
            title="No apps installed yet"
            detail="Pick a ready-made app below or craft your own in App Studio."
          />
        )}
      </section>

      {/* Browse apps catalog */}
      <section className="space-y-4">
        <h2 className="text-lg font-semibold tracking-tight">Browse apps</h2>

        {registryRes.offline && (
          <Alert className="border-primary/25 bg-accent/50">
            <WifiOff className="size-4 text-primary" />
            <AlertDescription className="text-foreground">
              Couldn&apos;t reach GitHub right now. Showing built-in apps you can still install
              offline.
            </AlertDescription>
          </Alert>
        )}

        <div ref={registryPreviewRef}>
          {registryPreview?.loading && (
            <Card>
              <CardContent className="py-5 text-sm text-muted-foreground">
                Downloading and verifying bundle…
              </CardContent>
            </Card>
          )}
          {registryPreview?.error && (
            <Alert variant="destructive">
              <AlertDescription>{registryPreview.error}</AlertDescription>
            </Alert>
          )}
          {registryPreview?.preview && (
            <InstallCard
              preview={registryPreview.preview}
              registryId={registryPreview.entryId}
              onCancel={() => setRegistryPreview(null)}
            />
          )}
        </div>

        <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
          <div className="relative flex-1">
            <Search className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              type="search"
              value={queryText}
              onChange={(e) => setQueryText(e.target.value)}
              placeholder="Search apps by name, collection, or tag…"
              className="pl-9"
            />
          </div>
          {categories.length > 0 && (
            <div className="flex flex-wrap gap-1.5">
              {["all", ...categories].map((cat) => (
                <Button
                  key={cat}
                  type="button"
                  size="sm"
                  variant={selectedCategory === cat ? "default" : "outline"}
                  className="rounded-full h-8 px-3 text-xs"
                  onClick={() => setSelectedCategory(cat)}
                >
                  {cat === "all" ? "All" : title(cat)}
                </Button>
              ))}
            </div>
          )}
        </div>

        {filteredCatalog.length === 0 ? (
          <p className="text-sm text-muted-foreground">
            {registryApps.length
              ? "No apps match that filter."
              : "No apps in your configured registries yet."}
          </p>
        ) : (
          <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
            {filteredCatalog.map((entry) => {
              const isNative = entry.kind === "native";
              const colls: string[] = Array.isArray(entry.collections) ? entry.collections : [];
              const links = entry.links || {};
              const metaParts = [
                isNative ? "Phone app" : "Web app",
                entry.version ? `v${entry.version}` : null,
                entry.author ? `@${entry.author}` : null,
              ].filter(Boolean);

              return (
                <div
                  key={entry.id}
                  className="flex flex-col justify-between gap-4 rounded-2xl border border-border bg-card p-5 transition-[border-color,box-shadow] duration-200 hover:border-primary/35 hover:shadow-xs"
                >
                  <div className="space-y-3">
                    <div className="flex items-start gap-3.5">
                      <AppIcon app={entry} size="md" />
                      <div className="min-w-0">
                        <h3 className="truncate text-[15px] font-semibold text-foreground">
                          {entry.display_name}
                        </h3>
                        <p className="mt-0.5 text-[13px] text-muted-foreground">
                          {metaParts.join(" · ")}
                        </p>
                      </div>
                    </div>

                    {entry.summary && (
                      <p className="line-clamp-2 text-sm leading-relaxed text-muted-foreground">
                        {entry.summary}
                      </p>
                    )}

                    {colls.length > 0 && (
                      <p className="text-[13px] text-muted-foreground">
                        Uses {colls.map((c) => words(c)).join(", ")}
                      </p>
                    )}

                    {entry.advisory && (
                      <Alert className="border-amber-500/40 bg-amber-500/10 py-2 text-amber-950 dark:text-amber-200">
                        <AlertTriangle className="size-3.5 text-amber-600 dark:text-amber-400" />
                        <AlertDescription className="text-[13px] text-amber-900/90 dark:text-amber-200/90">
                          <span className="font-semibold">
                            Notice ({entry.advisory.severity || "warning"}):{" "}
                          </span>
                          {entry.advisory.summary || ""}
                        </AlertDescription>
                      </Alert>
                    )}
                  </div>

                  <div className="space-y-2 border-t border-border/70 pt-3.5">
                    {isNative ? (
                      <>
                        <div className="flex flex-wrap gap-2">
                          {links.ios && (
                            <Button asChild size="sm">
                              <a href={links.ios} target="_blank" rel="noopener noreferrer">
                                Get for iPhone
                              </a>
                            </Button>
                          )}
                          {links.android && (
                            <Button asChild size="sm">
                              <a href={links.android} target="_blank" rel="noopener noreferrer">
                                Get for Android
                              </a>
                            </Button>
                          )}
                          {links.homepage && (
                            <Button asChild size="sm" variant="outline">
                              <a href={links.homepage} target="_blank" rel="noopener noreferrer">
                                Get app
                              </a>
                            </Button>
                          )}
                        </div>
                        <p className="text-[13px] text-muted-foreground">
                          Runs outside your Homestead and connects when you sign in.
                        </p>
                      </>
                    ) : entry.update_available ? (
                      <div className="flex flex-wrap items-center gap-2">
                        <Button
                          type="button"
                          size="sm"
                          onClick={() => openRegistryPreview(entry.id)}
                        >
                          Update ({entry.version})
                        </Button>
                        <Button asChild size="sm" variant="ghost">
                          <a
                            href={`#/studio?mode=remix&source=registry&app=${encodeURIComponent(entry.id)}`}
                          >
                            Remix
                          </a>
                        </Button>
                        <Button asChild size="sm" variant="ghost">
                          <a href={`#/apps/${encodeURIComponent(entry.id)}`}>Manage</a>
                        </Button>
                      </div>
                    ) : entry.installed_version ? (
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <span className="text-[13px] font-medium text-primary">
                          Installed (v{entry.installed_version})
                        </span>
                        <div className="flex items-center gap-1">
                          <Button asChild size="sm" variant="ghost">
                            <a
                              href={`#/studio?mode=remix&source=registry&app=${encodeURIComponent(entry.id)}`}
                            >
                              Remix
                            </a>
                          </Button>
                          <Button asChild size="sm" variant="ghost">
                            <a href={`#/apps/${encodeURIComponent(entry.id)}`}>Manage</a>
                          </Button>
                        </div>
                      </div>
                    ) : (
                      <div className="flex flex-wrap items-center gap-2">
                        <Button
                          type="button"
                          size="sm"
                          onClick={() => openRegistryPreview(entry.id)}
                        >
                          Preview &amp; Install
                        </Button>
                        <Button asChild size="sm" variant="ghost">
                          <a
                            href={`#/studio?mode=remix&source=registry&app=${encodeURIComponent(entry.id)}`}
                          >
                            Remix
                          </a>
                        </Button>
                      </div>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      {/* Wish for an app */}
      <WishForAppCard source="apps" />

      {/* Power-user tools tucked cleanly behind a disclosure */}
      <Collapsible open={advancedOpen} onOpenChange={setAdvancedOpen}>
        <CollapsibleTrigger asChild>
          <button
            type="button"
            className="inline-flex items-center gap-2 text-sm font-medium text-muted-foreground transition-colors duration-150 hover:text-foreground"
          >
            <ChevronDown
              className={cn(
                "size-4 transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)]",
                advancedOpen && "rotate-180",
              )}
            />
            <span>More app tools (manual task queue and local folder install)</span>
          </button>
        </CollapsibleTrigger>
        <CollapsibleContent className="mt-4 space-y-6">
          <section className="space-y-3">
            <h2 className="text-base font-semibold tracking-tight">Ask your AI assistant</h2>
            <InlineAgentTasksCard />
          </section>

          <section className="space-y-3">
            <h2 className="text-base font-semibold tracking-tight">Install from a folder</h2>
            <Card>
              <CardContent className="space-y-4 pt-6">
                <p className="text-sm text-muted-foreground">
                  Choose the app&apos;s folder (the one with manifest.json). You&apos;ll see what it
                  asks for before anything is installed.
                </p>
                <div className="flex items-center gap-3">
                  <Label
                    htmlFor="folder-bundle-picker"
                    className="inline-flex cursor-pointer items-center gap-2 rounded-md border border-input bg-background px-4 py-2 text-sm font-medium shadow-xs hover:bg-accent hover:text-accent-foreground"
                  >
                    <FolderUp className="size-4" />
                    Choose folder…
                  </Label>
                  <input
                    id="folder-bundle-picker"
                    type="file"
                    // @ts-expect-error webkitdirectory is a non-standard directory picker attribute
                    webkitdirectory=""
                    multiple
                    className="sr-only"
                    onChange={(e) => handleFolderPick(e.target.files)}
                  />
                  {folderState.loading && (
                    <span className="text-sm text-muted-foreground">Checking…</span>
                  )}
                </div>
                {folderState.error && (
                  <Alert variant="destructive">
                    <AlertDescription>{folderState.error}</AlertDescription>
                  </Alert>
                )}
                {folderState.preview && (
                  <InstallCard
                    preview={folderState.preview}
                    files={folderState.files}
                    onCancel={() => setFolderState({ loading: false })}
                  />
                )}
              </CardContent>
            </Card>
          </section>
        </CollapsibleContent>
      </Collapsible>
    </div>
  );
}

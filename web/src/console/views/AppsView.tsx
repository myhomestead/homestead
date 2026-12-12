import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ChevronDown,
  ExternalLink,
  FolderUp,
  Search,
  Sparkles,
  WifiOff,
} from "lucide-react";
import { api } from "@/lib/api";
import { title, words } from "@/lib/format";
import { cn } from "@/lib/utils";
import { AppIcon } from "../components/AppIcon";
import { InstallCard, readBundle } from "../components/InstallCard";
import { EmptyState } from "@/components/shared/empty-state";
import { PageHeader } from "@/components/shared/page-header";
import { Card, CardContent } from "@/components/ui/card";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";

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

export function AppsView() {
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [apps, setApps] = useState<any[]>([]);
  const [discoveredLocal, setDiscoveredLocal] = useState<any[]>([]);
  const [localPreview, setLocalPreview] = useState<{
    appId: string;
    loading: boolean;
    preview?: any;
    error?: string;
  } | null>(null);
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
      const [appsRes, regRes, localRes] = await Promise.all([
        api("GET", "apps"),
        api("GET", "registry").catch(() => ({
          apps: [],
          advisories: [],
          sources: [],
          offline: true,
        })),
        api<{ results?: any[] }>("GET", "apps/local-discovered").catch(() => ({ results: [] })),
      ]);
      setApps(appsRes.results || []);
      setRegistryRes(regRes || { apps: [], advisories: [], sources: [], offline: true });
      setDiscoveredLocal(localRes?.results || []);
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

  const openLocalPreview = async (appId: string) => {
    setLocalPreview({ appId, loading: true });
    try {
      const preview = await api("POST", `apps/${encodeURIComponent(appId)}:previewLocal`, {});
      setLocalPreview({ appId, loading: false, preview });
    } catch (err: any) {
      setLocalPreview({ appId, loading: false, error: err?.message || String(err) });
    }
  };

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
        title="Apps & Registry"
        actions={
          <Button asChild>
            <a href="#/ai?mode=build">
              <Sparkles className="mr-1.5 size-4" />
              Build an app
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

      {/* Auto-discovered local apps in ~/homestead/apps/ */}
      {discoveredLocal.length > 0 && (
        <section className="space-y-3">
          <div>
            <h2 className="text-lg font-semibold tracking-tight">Found in your Homestead folder</h2>
            <p className="text-xs text-muted-foreground">
              Uninstalled app folders detected on disk — preview permissions and install in one click.
            </p>
          </div>
          <div className="divide-y divide-border rounded-2xl border border-primary/30 bg-accent/20">
            {discoveredLocal.map((item) => (
              <div
                key={item.id}
                className="flex flex-col gap-3 p-4 sm:flex-row sm:items-center sm:justify-between"
              >
                <div className="min-w-0 space-y-0.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-[15px] font-semibold text-foreground">
                      {item.display_name || item.id}
                    </span>
                    {item.version && (
                      <span className="text-xs text-muted-foreground tabular-nums">
                        v{item.version}
                      </span>
                    )}
                    {!item.valid && <Badge variant="destructive">Invalid manifest</Badge>}
                  </div>
                  {item.description && (
                    <p className="text-sm text-muted-foreground">{item.description}</p>
                  )}
                  <p className="truncate font-mono text-[11px] text-muted-foreground">
                    {item.disk_path}
                  </p>
                  {item.error && <p className="text-xs text-destructive">{item.error}</p>}
                </div>
                <div className="shrink-0">
                  <Button
                    type="button"
                    size="sm"
                    disabled={!item.valid}
                    onClick={() => openLocalPreview(item.id)}
                  >
                    Preview &amp; Install
                  </Button>
                </div>
              </div>
            ))}
          </div>

          {localPreview && (
            <div>
              {localPreview.loading ? (
                <Card>
                  <CardContent className="py-6 text-sm text-muted-foreground">
                    Reading local app folder…
                  </CardContent>
                </Card>
              ) : localPreview.error ? (
                <Alert variant="destructive">
                  <AlertDescription>{localPreview.error}</AlertDescription>
                </Alert>
              ) : localPreview.preview ? (
                <InstallCard
                  preview={localPreview.preview}
                  localAppId={localPreview.appId}
                  onCancel={() => setLocalPreview(null)}
                  onInstalled={() => {
                    setLocalPreview(null);
                    loadData();
                  }}
                />
              ) : null}
            </div>
          )}
        </section>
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
                        <a href={`#/ai?mode=change&app=${encodeURIComponent(a.id)}`}>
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
            detail="Install a ready-made starter app below or build your own with AI or the CLI."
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
                            href={`#/ai?mode=remix&source=registry&app=${encodeURIComponent(entry.id)}`}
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
                              href={`#/ai?mode=remix&source=registry&app=${encodeURIComponent(entry.id)}`}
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
                            href={`#/ai?mode=remix&source=registry&app=${encodeURIComponent(entry.id)}`}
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

      {/* Local folder install */}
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
            <span>Install from a local folder</span>
          </button>
        </CollapsibleTrigger>
        <CollapsibleContent className="mt-4 space-y-6">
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

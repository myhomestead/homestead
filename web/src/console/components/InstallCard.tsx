import { useEffect, useState } from "react";
import { AlertTriangle, Info, ShieldCheck, Sparkles } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { prettyValue } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import {
  OverlapApprovalSection,
  buildCollectionResolutions,
  type CollectionDef,
  type OverlapChoiceMode,
  type OverlapSuggestion,
} from "./OverlapApprovalSection";
import { Card, CardContent, CardFooter, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";

export async function readBundle(fileList: FileList | File[] | null): Promise<Record<string, string>> {
  const files: Record<string, string> = {};
  const list = fileList ? Array.from(fileList) : [];
  if (!list.length) throw new Error("Choose a folder.");
  const first = list[0] as File & { webkitRelativePath?: string };
  const root = (first.webkitRelativePath || first.name).split("/")[0];
  for (const f of list as Array<File & { webkitRelativePath?: string }>) {
    let path = f.webkitRelativePath || f.name;
    if (path.startsWith(root + "/")) path = path.slice(root.length + 1);
    if (path.split("/").some((seg) => seg.startsWith("."))) continue;
    const bytes = new Uint8Array(await f.arrayBuffer());
    let bin = "";
    for (let i = 0; i < bytes.length; i += 0x8000) {
      bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    }
    files[path] = btoa(bin);
  }
  if (!files["manifest.json"]) throw new Error("That folder has no manifest.json.");
  return files;
}

export function formatFieldMap(fieldMap?: Record<string, string> | null): string | null {
  const entries = Object.entries(fieldMap || {});
  if (!entries.length) return null;
  return entries.map(([from, to]) => `${from} → ${to}`).join(", ");
}

export function BindingSummary({ appLabel, binding }: { appLabel: string; binding: any }) {
  const fieldMapText = formatFieldMap(binding.field_map);
  const defaultsEntries = Object.entries(binding.defaults || {});

  return (
    <div className="space-y-1 text-sm">
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="font-semibold text-foreground">{appLabel}&apos;s</span>
        <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs">
          {binding.app_collection}
        </code>
        <span className="text-muted-foreground">→ shared with</span>
        <a
          href={`#/c/${encodeURIComponent(binding.target_collection || "")}`}
          className="font-semibold text-primary underline underline-offset-4 hover:opacity-80"
        >
          {binding.target_collection}
        </a>
        {binding.schema_version && binding.schema_version > 1 && (
          <Badge variant="secondary">v{binding.schema_version}</Badge>
        )}
      </div>
      {fieldMapText && (
        <div className="text-xs text-muted-foreground">Fields mapped: {fieldMapText}</div>
      )}
      {binding.filter && (
        <div className="text-xs text-muted-foreground">
          Only items matching:{" "}
          <code className="rounded bg-muted px-1 py-0.5 font-mono text-[11px]">
            {binding.filter}
          </code>
        </div>
      )}
      {defaultsEntries.length > 0 && (
        <div className="text-xs text-muted-foreground">
          Defaults on new items:{" "}
          {defaultsEntries.map(([k, v]) => `${k} = ${prettyValue(v)}`).join(", ")}
        </div>
      )}
    </div>
  );
}

export function aiDestinationText(aiSettings: any): string | null {
  const mode = aiSettings?.mode || "off";
  if (mode === "local") {
    const kind = aiSettings?.local_provider?.kind;
    const label =
      kind === "lm_studio"
        ? "LM Studio"
        : kind === "ollama"
          ? "Ollama"
          : "your local AI server";
    return `Runs privately on this computer via ${label}.`;
  }
  if (mode === "cloud") {
    const kind = aiSettings?.cloud_provider?.kind;
    if (kind === "openai" && aiSettings?.cloud_provider?.auth_mode === "chatgpt_signin") {
      return "Uses your connected ChatGPT plan — never sent to the app developer.";
    }
    const labelMap: Record<string, string> = {
      anthropic: "Claude (Anthropic)",
      openai: "OpenAI",
      gemini: "Gemini (Google)",
      openai_compat: "cloud AI",
    };
    const label = (kind && labelMap[kind]) || "cloud AI";
    return `Uses your configured ${label} provider — never sent to the app developer.`;
  }
  if (mode === "hybrid") {
    return "Uses your configured local and cloud AI providers — never sent to the app developer.";
  }
  return null;
}

export function AiPrivacySection({
  aiMeta,
  hasAiScope,
  aiSettings,
}: {
  aiMeta?: any;
  hasAiScope?: boolean;
  aiSettings?: any;
}) {
  if (!aiMeta && !hasAiScope) return null;
  const mode = aiSettings?.mode || "off";
  const dest = aiDestinationText(aiSettings);
  const needsAiWarning = Boolean(aiMeta?.required) && mode === "off";

  return (
    <div className="space-y-1.5">
      {needsAiWarning ? (
        <Alert className="border-amber-500/40 bg-amber-500/10 text-amber-950 dark:text-amber-200">
          <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
          <AlertTitle>AI model required</AlertTitle>
          <AlertDescription className="text-amber-900/90 dark:text-amber-200/90">
            This app needs an AI model set up on your Homestead to work. You can configure one in Settings.
          </AlertDescription>
        </Alert>
      ) : (
        <Alert className="border-primary/25 bg-accent/50">
          <Sparkles className="size-4 text-primary" />
          <AlertTitle>AI on your Homestead</AlertTitle>
          <AlertDescription>
            {dest ||
              "AI is turned off on your Homestead right now. Smart features stay off until you turn on a model in Settings."}
          </AlertDescription>
        </Alert>
      )}
      {aiMeta?.reason && (
        <p className="text-xs text-muted-foreground">Why it uses AI: {aiMeta.reason}</p>
      )}
      {aiMeta?.default_local_only && (
        <p className="text-xs text-muted-foreground">
          Defaults to local AI on this computer only (never sent to cloud providers unless you change it).
        </p>
      )}
    </div>
  );
}

interface InstallCardProps {
  preview: any;
  registryId?: string;
  files?: Record<string, string>;
  onCancel?: () => void;
  onInstalled?: (app: any) => void;
}

export function InstallCard({
  preview,
  registryId,
  files,
  onCancel,
  onInstalled,
}: InstallCardProps) {
  const { refreshTypes, navigate } = useHomestead();
  const [choices, setChoices] = useState<Record<string, OverlapChoiceMode>>({});
  const [aiSettings, setAiSettings] = useState<any>({ mode: "off" });
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState("");

  const colls: CollectionDef[] = Array.isArray(preview.collections) ? preview.collections : [];
  const overlaps: OverlapSuggestion[] = Array.isArray(preview.overlap_suggestions)
    ? preview.overlap_suggestions
    : [];
  const isUpgrade = Boolean(preview.current_version);
  const newScopes: string[] = Array.isArray(preview.new_scopes) ? preview.new_scopes : [];
  const addedCollections: string[] = Array.isArray(preview.added_collections)
    ? preview.added_collections
    : [];
  const reviewNotes: Array<{ level?: string; message: string }> = Array.isArray(preview.review)
    ? preview.review
    : [];
  const reviewWarnings = reviewNotes.filter((n) => n.level === "warning");
  const reviewInfos = reviewNotes.filter((n) => n.level !== "warning");
  const hasUpgradeExpansion = isUpgrade && (newScopes.length > 0 || addedCollections.length > 0);
  const regEntry = preview.registry_entry || null;
  const regSrc = regEntry?.source || null;
  const appId = String(regEntry?.id || preview.app || "app").replace(/^apps\//, "");
  const aiMeta = preview.ai || null;
  const hasAiScope =
    Boolean(aiMeta) ||
    (Array.isArray(preview.permissions) &&
      preview.permissions.some((p: string) => String(p).includes("AI"))) ||
    newScopes.some((s) => s === "ai:use" || s === "ai:vision");

  useEffect(() => {
    if (!hasAiScope) return;
    let cancelled = false;
    api("GET", "homestead/ai-settings")
      .then((res) => {
        if (!cancelled) setAiSettings(res);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [hasAiScope]);

  const handleInstall = async () => {
    setInstalling(true);
    setError("");
    try {
      const collection_resolutions =
        overlaps.length > 0
          ? buildCollectionResolutions(appId, colls, overlaps, choices)
          : {};
      const hasRes = Object.keys(collection_resolutions).length > 0;
      let app: any;
      if (registryId) {
        app = await api(
          "POST",
          `registry/${encodeURIComponent(registryId)}:install`,
          hasRes ? { collection_resolutions } : {},
        );
      } else {
        const payload = hasRes ? { files, collection_resolutions } : { files };
        app = await api("POST", "apps:install", payload);
      }
      await refreshTypes();
      toast.success(
        isUpgrade
          ? `Upgraded ${preview.display_name} to ${preview.version}`
          : `Installed ${preview.display_name}`,
      );
      if (onInstalled) {
        onInstalled(app);
      } else {
        navigate(`/apps/${encodeURIComponent(app.id)}`);
      }
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setInstalling(false);
    }
  };

  return (
    <Card className="border-primary/30 shadow-sm">
      <CardHeader className="pb-3">
        <CardTitle className="text-lg">
          {isUpgrade
            ? `Upgrade ${preview.display_name} from ${preview.current_version} to ${preview.version}`
            : `Install ${preview.display_name} ${preview.version}`}
        </CardTitle>
        {regEntry && (
          <p className="text-xs text-muted-foreground flex flex-wrap items-center gap-1">
            {regSrc?.github && (
              <>
                <span>Source:</span>
                <code className="rounded bg-muted px-1 py-0.5 font-mono text-[11px]">
                  github.com/{regSrc.github}
                </code>
              </>
            )}
            {regSrc?.commit && (
              <>
                <span>@</span>
                <code
                  title={regSrc.commit}
                  className="rounded bg-muted px-1 py-0.5 font-mono text-[11px]"
                >
                  {regSrc.commit.slice(0, 12)}
                </code>
              </>
            )}
            {regSrc?.path && regSrc.path !== "." && (
              <>
                <span>(</span>
                <code className="rounded bg-muted px-1 py-0.5 font-mono text-[11px]">
                  {regSrc.path}
                </code>
                <span>)</span>
              </>
            )}
            {regEntry.bundle_sha256 && (
              <>
                <span>· SHA-256</span>
                <code
                  title={regEntry.bundle_sha256}
                  className="rounded bg-muted px-1 py-0.5 font-mono text-[11px]"
                >
                  {regEntry.bundle_sha256.slice(0, 16)}…
                </code>
              </>
            )}
          </p>
        )}
      </CardHeader>

      <CardContent className="space-y-4">
        <Alert className="border-primary/25 bg-accent/50">
          <ShieldCheck className="size-4 text-primary" />
          <AlertDescription className="text-foreground">
            Runs privately inside your Homestead. Its server code has no internet access, and its
            pages are restricted to your Homestead.
          </AlertDescription>
        </Alert>

        {hasAiScope && (
          <AiPrivacySection aiMeta={aiMeta} hasAiScope={hasAiScope} aiSettings={aiSettings} />
        )}

        {hasUpgradeExpansion && (
          <Alert className="border-amber-500/40 bg-amber-500/10 text-amber-950 dark:text-amber-200">
            <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
            <AlertTitle>This update asks for more access</AlertTitle>
            <AlertDescription className="text-amber-900/90 dark:text-amber-200/90 space-y-1">
              {newScopes.length > 0 && <p>New permissions: {newScopes.join(", ")}</p>}
              {addedCollections.length > 0 && (
                <p>Additional collections: {addedCollections.join(", ")}</p>
              )}
            </AlertDescription>
          </Alert>
        )}

        {Array.isArray(preview.permissions) && preview.permissions.length > 0 && (
          <div className="space-y-1.5">
            <p className="text-sm font-medium text-foreground">It will be able to:</p>
            <ul className="list-disc space-y-1 pl-5 text-sm text-muted-foreground">
              {preview.permissions.map((p: string, idx: number) => (
                <li key={idx}>{p}</li>
              ))}
            </ul>
          </div>
        )}

        {overlaps.length > 0 ? (
          <OverlapApprovalSection
            appKey={appId}
            collections={colls}
            overlapSuggestions={overlaps}
            allowChoice={true}
            choices={choices}
            onChoiceChange={(collName, mode) =>
              setChoices((prev) => ({ ...prev, [collName]: mode }))
            }
          />
        ) : colls.length > 0 ? (
          <div className="space-y-1.5">
            <p className="text-sm font-medium text-foreground">Collections it defines:</p>
            <ul className="list-disc space-y-1 pl-5 text-sm text-muted-foreground">
              {colls.map((c) => (
                <li key={c.name} className="space-x-1.5">
                  <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs text-foreground">
                    {c.name}
                  </code>
                  {c.description && <span>— {c.description}</span>}
                  {(c.status === "conflict" || c.overlaps) && (
                    <Badge variant="destructive">Overlaps existing</Badge>
                  )}
                </li>
              ))}
            </ul>
          </div>
        ) : null}

        {reviewWarnings.length > 0 && (
          <Alert className="border-amber-500/40 bg-amber-500/10 text-amber-950 dark:text-amber-200">
            <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
            <AlertTitle>The steward&apos;s warnings</AlertTitle>
            <AlertDescription className="text-amber-900/90 dark:text-amber-200/90">
              <ul className="list-disc space-y-1 pl-4">
                {reviewWarnings.map((n, i) => (
                  <li key={i}>{n.message}</li>
                ))}
              </ul>
            </AlertDescription>
          </Alert>
        )}

        {reviewInfos.length > 0 && (
          <Alert>
            <Info className="size-4" />
            <AlertTitle>Review notes</AlertTitle>
            <AlertDescription>
              <ul className="list-disc space-y-1 pl-4">
                {reviewInfos.map((n, i) => (
                  <li key={i}>{n.message}</li>
                ))}
              </ul>
            </AlertDescription>
          </Alert>
        )}

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
      </CardContent>

      <CardFooter className="flex flex-wrap gap-2">
        <Button type="button" disabled={installing} onClick={handleInstall}>
          {installing ? (isUpgrade ? "Upgrading…" : "Installing…") : isUpgrade ? "Upgrade" : "Install"}
        </Button>
        {onCancel && (
          <Button type="button" variant="outline" disabled={installing} onClick={onCancel}>
            Cancel
          </Button>
        )}
      </CardFooter>
    </Card>
  );
}

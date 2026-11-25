import { useState } from "react";
import { Copy, Sparkles } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { promptForAgentTask } from "./WishForAppCard";
import { Button } from "@/components/ui/button";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Label } from "@/components/ui/label";

export interface CollectionFieldDef {
  name: string;
  kind?: string;
  values?: string[];
  target?: string;
  item?: { kind?: string };
  [key: string]: unknown;
}

export interface CollectionDef {
  name: string;
  description?: string;
  fields?: CollectionFieldDef[];
  status?: string;
  overlaps?: boolean;
  [key: string]: unknown;
}

export interface OverlapSuggestion {
  app_collection: string;
  target_collection: string;
  summary?: string;
  field_map?: Record<string, string>;
  [key: string]: unknown;
}

export type OverlapChoiceMode = "share" | "separate";

export interface CollectionResolution {
  mode: "bind_existing" | "create_separate";
  target_collection?: string;
  field_map?: Record<string, string>;
  target_name?: string;
}

export function separateCollectionName(appKey: string, collName: string): string {
  let ns = String(appKey || "app")
    .toLowerCase()
    .replace(/[^a-z0-9_]/g, "_");
  if (!/^[a-z]/.test(ns)) ns = `a${ns}`;
  const full = `${ns}_${collName}`;
  if (full.length <= 48) return full;
  if (collName.length + 2 <= 48) {
    let prefix = ns.slice(0, 47 - collName.length).replace(/_+$/, "");
    if (!prefix) prefix = "a";
    return `${prefix}_${collName}`;
  }
  const prefix = ns.slice(0, 8).replace(/_+$/, "") || "a";
  return `${prefix}_${collName.slice(0, 47 - prefix.length)}`;
}

export function buildCollectionResolutions(
  appKey: string,
  collections: CollectionDef[] | undefined,
  overlapSuggestions: OverlapSuggestion[] | undefined,
  choices: Record<string, OverlapChoiceMode>,
): Record<string, CollectionResolution> {
  const colls = Array.isArray(collections) ? collections : [];
  const sugByColl = new Map(
    (Array.isArray(overlapSuggestions) ? overlapSuggestions : []).map((s) => [s.app_collection, s]),
  );
  const out: Record<string, CollectionResolution> = {};
  for (const c of colls) {
    const sug = sugByColl.get(c.name);
    if (!sug) continue;
    const mode = choices[c.name] ?? "share";
    if (mode === "share") {
      out[c.name] = {
        mode: "bind_existing",
        target_collection: sug.target_collection,
        field_map: sug.field_map || {},
      };
    } else {
      out[c.name] = {
        mode: "create_separate",
        target_name: separateCollectionName(appKey, c.name),
      };
    }
  }
  return out;
}

interface OverlapApprovalSectionProps {
  appKey: string;
  collections?: CollectionDef[];
  overlapSuggestions?: OverlapSuggestion[];
  allowChoice?: boolean;
  choices: Record<string, OverlapChoiceMode>;
  onChoiceChange: (collName: string, mode: OverlapChoiceMode) => void;
}

export function OverlapApprovalSection({
  appKey,
  collections,
  overlapSuggestions,
  allowChoice = false,
  choices,
  onChoiceChange,
}: OverlapApprovalSectionProps) {
  const [queuedTasks, setQueuedTasks] = useState<Record<string, any>>({});
  const [queueing, setQueueing] = useState<Record<string, boolean>>({});

  const colls = Array.isArray(collections) ? collections : [];
  if (colls.length === 0) return null;

  const sugByColl = new Map(
    (Array.isArray(overlapSuggestions) ? overlapSuggestions : []).map((s) => [s.app_collection, s]),
  );

  const askAssistant = async (c: CollectionDef, sug: OverlapSuggestion) => {
    setQueueing((prev) => ({ ...prev, [c.name]: true }));
    try {
      const created = await api("POST", "agent-tasks", {
        kind: "mesh_schemas",
        title: `Connect ${appKey}'s ${c.name} with ${sug.target_collection}`,
        detail:
          sug.summary ||
          `Map ${appKey}'s ${c.name} collection cleanly onto ${sug.target_collection} in your Homestead.`,
        context: {
          app_id: appKey,
          app_collection: c.name,
          target_collection: sug.target_collection,
          suggested_field_map: sug.field_map || {},
        },
      });
      setQueuedTasks((prev) => ({ ...prev, [c.name]: created }));
      toast.success("Queued for your AI assistant.");
    } catch (err: any) {
      toast.error(err?.message || "Could not queue task");
    } finally {
      setQueueing((prev) => ({ ...prev, [c.name]: false }));
    }
  };

  const copyPrompt = async (task: any) => {
    const prompt = promptForAgentTask(task);
    try {
      await navigator.clipboard.writeText(prompt);
      toast.success("Prompt copied to clipboard");
    } catch {
      window.prompt("Copy this:", prompt);
    }
  };

  return (
    <div className="my-3 space-y-2.5">
      <p className="text-sm font-medium text-foreground">Collections this app defines:</p>
      <ul className="space-y-3 pl-0 list-none">
        {colls.map((c) => {
          const fieldNames = (c.fields || []).map((f) => f.name).filter(Boolean);
          const desc = [
            c.description || "",
            fieldNames.length ? `Fields: ${fieldNames.join(", ")}` : "",
          ]
            .filter(Boolean)
            .join(" · ");
          const sug = sugByColl.get(c.name);
          const selectedMode: OverlapChoiceMode = choices[c.name] ?? "share";
          const groupId = `overlap-${appKey}-${c.name}`;
          const queued = queuedTasks[c.name];

          return (
            <li key={c.name} className="rounded-lg border border-border bg-muted/30 p-3">
              <div className="font-semibold text-sm text-foreground">{c.name}</div>
              {desc && <div className="mt-0.5 text-xs text-muted-foreground">{desc}</div>}

              {sug && allowChoice && (
                <div className="mt-3 space-y-2.5">
                  <RadioGroup
                    value={selectedMode}
                    onValueChange={(val) => onChoiceChange(c.name, val as OverlapChoiceMode)}
                    className="gap-2"
                  >
                    <Label
                      htmlFor={`${groupId}-share`}
                      className="flex cursor-pointer items-start gap-2.5 rounded-lg border border-border bg-background p-2.5 font-normal hover:bg-accent/40"
                    >
                      <RadioGroupItem id={`${groupId}-share`} value="share" className="mt-0.5" />
                      <div className="space-y-0.5">
                        <div className="text-sm font-medium text-foreground">
                          Share with {sug.target_collection}
                        </div>
                        <div className="text-xs text-muted-foreground">
                          {sug.summary ||
                            `Combines with your Homestead's existing ${sug.target_collection} collection.`}
                        </div>
                      </div>
                    </Label>

                    <Label
                      htmlFor={`${groupId}-separate`}
                      className="flex cursor-pointer items-start gap-2.5 rounded-lg border border-border bg-background p-2.5 font-normal hover:bg-accent/40"
                    >
                      <RadioGroupItem id={`${groupId}-separate`} value="separate" className="mt-0.5" />
                      <div className="space-y-0.5">
                        <div className="text-sm font-medium text-foreground">Keep separate</div>
                        <div className="text-xs text-muted-foreground">
                          Creates its own separate collection in your Homestead.
                        </div>
                      </div>
                    </Label>
                  </RadioGroup>

                  <div className="flex flex-wrap items-center gap-2 pt-0.5">
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      disabled={Boolean(queueing[c.name])}
                      onClick={() => askAssistant(c, sug)}
                    >
                      <Sparkles className="mr-1.5 size-3.5" />
                      {queueing[c.name] ? "Queueing…" : "Ask my AI assistant to connect them"}
                    </Button>
                  </div>

                  {queued && (
                    <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-primary/25 bg-accent/50 px-3 py-2 text-xs">
                      <span className="font-medium text-foreground">
                        Queued for your AI assistant.
                      </span>
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        onClick={() => copyPrompt(queued)}
                      >
                        <Copy className="mr-1.5 size-3.5" />
                        Copy prompt for your AI assistant
                      </Button>
                    </div>
                  )}
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}

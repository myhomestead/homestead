import { useCallback, useEffect, useState, type ReactNode } from "react";
import { AlertTriangle, ExternalLink, RotateCcw } from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { formatKind, isPlainObject, prettyValue, title, when, words } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { BindingSummary } from "../components/InstallCard";
import { PageHeader } from "@/components/shared/page-header";
import { Card, CardContent } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";

function PrettyNode({ value, depth = 0 }: { value: unknown; depth?: number }): ReactNode {
  if (value === null || value === undefined || value === "") return null;
  if (depth >= 5) return prettyValue(value, depth);
  if (Array.isArray(value)) {
    if (!value.length) return <span className="text-muted-foreground">None</span>;
    const hasNested = value.some((item) => isPlainObject(item) || Array.isArray(item));
    if (!hasNested) return prettyValue(value, depth);
    return (
      <ul className="list-disc space-y-1 pl-4">
        {value.map((item, i) => (
          <li key={i}>
            <PrettyNode value={item} depth={depth + 1} />
          </li>
        ))}
      </ul>
    );
  }
  if (isPlainObject(value) && !("amount" in value && "currency_code" in value)) {
    const entries = Object.entries(value).filter(
      ([, val]) => val !== null && val !== undefined && val !== "",
    );
    if (!entries.length) return <span className="text-muted-foreground">Empty</span>;
    return (
      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
        {entries.map(([k, val]) => (
          <div key={k} className="contents">
            <dt className="font-medium text-muted-foreground">{title(k)}</dt>
            <dd className="text-foreground">
              <PrettyNode value={val} depth={depth + 1} />
            </dd>
          </div>
        ))}
      </dl>
    );
  }
  return prettyValue(value, depth);
}

export function SchemaMigrationPreview({ preview }: { preview: any }) {
  const changes: any[] = Array.isArray(preview.changes) ? preview.changes : [];
  const bindings: any[] = Array.isArray(preview.bindings) ? preview.bindings : [];
  const colls: any[] = Array.isArray(preview.collections) ? preview.collections : [];
  const tier = String(preview.tier || "").toLowerCase();
  const tierLabel =
    tier === "breaking"
      ? "Breaking change — needs your approval"
      : tier === "additive"
        ? "Additive update"
        : "Schema update";
  const fromVer = preview.from_version ? `v${preview.from_version} → ` : "";
  const toVer = preview.schema_version ? `v${preview.schema_version}` : "";

  return (
    <Card>
      <CardContent className="space-y-4 pt-5">
        <div className="flex flex-wrap items-center gap-2 text-sm">
          <span className="font-semibold text-foreground">{preview.app_id || "App"}</span>
          <span>wants to update its data layout</span>
          {toVer && (
            <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs">
              {fromVer}
              {toVer}
            </code>
          )}
          <Badge variant={tier === "breaking" ? "destructive" : "secondary"}>{tierLabel}</Badge>
        </div>

        {changes.length > 0 ? (
          <ul className="space-y-1.5 text-sm">
            {changes.map((c, idx) => {
              const cTier = String(c.tier || "").toLowerCase();
              return (
                <li key={idx} className="flex flex-wrap items-center gap-2">
                  <Badge variant={cTier === "breaking" ? "destructive" : "secondary"}>
                    {cTier === "breaking" ? "Breaking" : "Additive"}
                  </Badge>
                  <span>
                    {c.summary ||
                      `${c.collection}${c.field ? `.${c.field}` : ""}: ${words(String(c.kind || "changed"))}`}
                  </span>
                </li>
              );
            })}
          </ul>
        ) : (
          <p className="text-sm text-muted-foreground">No field-level changes listed.</p>
        )}

        {bindings.length > 0 && (
          <div className="space-y-2">
            <p className="text-sm font-semibold text-foreground">
              How it will connect to your Homestead&apos;s data:
            </p>
            <div className="space-y-2">
              {bindings.map((b, i) => (
                <div key={i} className="rounded-lg border border-border bg-muted/25 p-3">
                  <BindingSummary appLabel={preview.app_id || "App"} binding={b} />
                </div>
              ))}
            </div>
          </div>
        )}

        {colls.length > 0 && (
          <details className="text-sm">
            <summary className="cursor-pointer text-xs font-medium text-muted-foreground hover:text-foreground">
              Inspect {colls.length} updated {colls.length === 1 ? "collection" : "collections"}
            </summary>
            <ul className="mt-2 list-disc space-y-1 pl-5 text-xs text-muted-foreground">
              {colls.map((c: any) => (
                <li key={c.name}>
                  <strong className="text-foreground">{c.name}</strong> —{" "}
                  {(c.fields || []).map((f: any) => `${f.name} (${formatKind(f)})`).join(", ")}
                </li>
              ))}
            </ul>
          </details>
        )}
      </CardContent>
    </Card>
  );
}

export function UpsertBindingPreview({ preview }: { preview: any }) {
  const b = preview.binding || {};
  const fieldEntries = Object.entries(b.field_map || {});
  const defaultsEntries = Object.entries(b.defaults || {});
  const samples: any[] = Array.isArray(preview.sample_projections)
    ? preview.sample_projections
    : [];

  return (
    <Card>
      <CardContent className="space-y-4 pt-5">
        <div className="flex flex-wrap items-center gap-1.5 text-sm">
          <span className="font-semibold text-foreground">
            {b.app_id || "This app"}&apos;s
          </span>
          <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs">
            {b.app_collection || ""}
          </code>
          <span>will share data with</span>
          <a
            href={`#/c/${encodeURIComponent(b.target_collection || "")}`}
            className="font-semibold text-primary underline underline-offset-4"
          >
            {b.target_collection || ""}
          </a>
          {b.schema_version && <Badge variant="secondary">v{b.schema_version}</Badge>}
        </div>

        {preview.replaces_binding && (
          <p className="text-xs text-muted-foreground">
            This replaces its existing connection to &ldquo;
            {preview.replaces_binding.target_collection}&rdquo;.
          </p>
        )}

        <div className="space-y-2">
          <p className="text-sm font-semibold text-foreground">Field mapping</p>
          {fieldEntries.length > 0 ? (
            <div className="rounded-lg border border-border overflow-hidden">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>App field</TableHead>
                    <TableHead>Household field</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {fieldEntries.map(([from, to]) => (
                    <TableRow key={from}>
                      <TableCell>
                        <code className="font-mono text-xs">{from}</code>
                      </TableCell>
                      <TableCell>
                        <code className="font-mono text-xs">{String(to)}</code>
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </div>
          ) : (
            <p className="text-sm text-muted-foreground">
              Fields match directly without renaming.
            </p>
          )}
        </div>

        {b.filter && (
          <p className="text-sm">
            <strong>Filter: </strong>
            Only includes items matching{" "}
            <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs">{b.filter}</code>
          </p>
        )}

        {defaultsEntries.length > 0 && (
          <p className="text-sm">
            <strong>Defaults on new items: </strong>
            {defaultsEntries.map(([k, v]) => `${k} = ${prettyValue(v)}`).join(", ")}
          </p>
        )}

        {samples.length > 0 && (
          <details className="text-sm">
            <summary className="cursor-pointer text-xs font-medium text-muted-foreground hover:text-foreground">
              Preview {samples.length} sample {samples.length === 1 ? "record" : "records"} as the
              app will see them
            </summary>
            <div className="mt-2 space-y-2">
              {samples.map((rec, i) => (
                <div key={i} className="rounded-lg border border-border bg-muted/25 p-3">
                  <PrettyNode value={rec} />
                </div>
              ))}
            </div>
          </details>
        )}
      </CardContent>
    </Card>
  );
}

export function AlterCollectionCard({ op }: { op: any }) {
  const diffs: string[] = Array.isArray(op.diff_summary) ? op.diff_summary : [];
  const lenses: any[] = Array.isArray(op.lenses) ? op.lenses : [];
  const blast: any[] = Array.isArray(op.blast_radius) ? op.blast_radius : [];
  const samples: any[] = Array.isArray(op.sample_diffs) ? op.sample_diffs : [];
  const verLabel = op.created_collection
    ? `New collection (v${op.to_version || 1})`
    : `v${op.from_version || 1} → v${op.to_version || 2}`;

  return (
    <Card>
      <CardContent className="space-y-4 pt-5">
        <div className="flex flex-wrap items-center gap-2 text-sm">
          <span className="font-semibold text-foreground">Schema evolution:</span>
          <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs">
            {op.collection || ""}
          </code>
          <Badge variant="secondary">{verLabel}</Badge>
          {typeof op.records_validated === "number" && (
            <span className="text-xs text-muted-foreground">
              · {op.records_validated} record(s) validated
            </span>
          )}
          {op.records_backfilled > 0 && (
            <span className="text-xs text-muted-foreground">
              · {op.records_backfilled} backfilled
            </span>
          )}
        </div>

        {diffs.length > 0 ? (
          <ul className="list-disc space-y-1 pl-5 text-sm text-muted-foreground">
            {diffs.map((d, i) => (
              <li key={i}>{d}</li>
            ))}
          </ul>
        ) : (
          <p className="text-sm text-muted-foreground">No field changes.</p>
        )}

        {lenses.length > 0 && (
          <div className="space-y-1.5">
            <p className="text-sm font-semibold text-foreground">Schema lenses</p>
            <ul className="space-y-1.5 text-sm">
              {lenses.map((l, i) =>
                l.kind === "js_additive" ? (
                  <li key={i} className="flex flex-wrap items-center gap-2">
                    <Badge variant="outline">
                      {l.backfill ? "JS additive (backfill)" : "JS additive (lazy)"}
                    </Badge>
                    <span>Computes {(l.target_fields || []).join(", ")}</span>
                  </li>
                ) : (
                  <li key={i} className="flex flex-wrap items-center gap-2">
                    <Badge variant="outline">Declarative lens</Badge>
                    <span>{(l.ops || []).map((o: any) => o.op).join(", ")}</span>
                  </li>
                ),
              )}
            </ul>
          </div>
        )}

        {blast.length > 0 && (
          <Alert className="border-amber-500/40 bg-amber-500/10 text-amber-950 dark:text-amber-200">
            <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
            <AlertTitle>Other apps referencing changed fields</AlertTitle>
            <AlertDescription className="text-amber-900/90 dark:text-amber-200/90">
              <ul className="list-disc space-y-1 pl-4">
                {blast.map((b, i) => (
                  <li key={i}>{b.reason || `${b.app_id}: ${b.field}`}</li>
                ))}
              </ul>
            </AlertDescription>
          </Alert>
        )}

        {samples.length > 0 && (
          <details className="text-sm">
            <summary className="cursor-pointer font-semibold text-foreground">
              Sample record diffs ({samples.length})
            </summary>
            <div className="mt-3 space-y-4">
              {samples.map((s, i) => (
                <div key={i} className="space-y-1.5">
                  <p className="text-xs text-muted-foreground">
                    <code className="font-mono">{s.path}</code>
                  </p>
                  <div className="grid gap-3 sm:grid-cols-2">
                    <div>
                      <p className="mb-1 text-xs font-medium text-muted-foreground">Before</p>
                      <pre className="overflow-x-auto rounded-md bg-muted p-2.5 font-mono text-xs">
                        {JSON.stringify(s.before, null, 2)}
                      </pre>
                    </div>
                    <div>
                      <p className="mb-1 text-xs font-medium text-muted-foreground">After</p>
                      <pre className="overflow-x-auto rounded-md bg-muted p-2.5 font-mono text-xs">
                        {JSON.stringify(s.after, null, 2)}
                      </pre>
                    </div>
                  </div>
                </div>
              ))}
            </div>
          </details>
        )}
      </CardContent>
    </Card>
  );
}

export function OpsPreview({ ops }: { ops: any[] }) {
  return (
    <div className="space-y-3">
      {ops.map((op, idx) => {
        if (op.op === "alter_collection") return <AlterCollectionCard key={idx} op={op} />;
        if (op.op === "upsert_binding") return <UpsertBindingPreview key={idx} preview={op} />;
        if (op.op === "sync_app_schema") return <SchemaMigrationPreview key={idx} preview={op} />;
        if (op.op === "install_source") {
          return (
            <Card key={idx}>
              <CardContent className="space-y-2 pt-5">
                <p className="text-sm font-semibold text-foreground">
                  Install one-way source: {op.display_name || op.id || ""} {op.version || ""}
                </p>
                {Array.isArray(op.capability_summary) && (
                  <ul className="list-disc space-y-1 pl-5 text-sm text-muted-foreground">
                    {op.capability_summary.map((x: string, i: number) => (
                      <li key={i}>{x}</li>
                    ))}
                  </ul>
                )}
              </CardContent>
            </Card>
          );
        }
        if (op.op === "install_app" && op.permissions) {
          return (
            <Card key={idx}>
              <CardContent className="space-y-2 pt-5">
                <p className="text-sm font-semibold text-foreground">
                  Install app: {op.display_name || ""} {op.version || ""}
                </p>
                <ul className="list-disc space-y-1 pl-5 text-sm text-muted-foreground">
                  {op.permissions.map((x: string, i: number) => (
                    <li key={i}>{x}</li>
                  ))}
                </ul>
              </CardContent>
            </Card>
          );
        }
        if (op.op === "mutate_record") {
          return (
            <Card key={idx}>
              <CardContent className="space-y-3 pt-5">
                <p className="text-sm">
                  <strong className="text-foreground">Record change: </strong>
                  <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs">
                    {op.path || ""}
                  </code>
                </p>
                <div className="grid gap-3 sm:grid-cols-2">
                  {op.before && (
                    <div>
                      <p className="mb-1 text-xs font-medium text-muted-foreground">Before</p>
                      <pre className="overflow-x-auto rounded-md bg-muted p-2.5 font-mono text-xs">
                        {JSON.stringify(op.before, null, 2)}
                      </pre>
                    </div>
                  )}
                  {op.after && (
                    <div>
                      <p className="mb-1 text-xs font-medium text-muted-foreground">After</p>
                      <pre className="overflow-x-auto rounded-md bg-muted p-2.5 font-mono text-xs">
                        {JSON.stringify(op.after, null, 2)}
                      </pre>
                    </div>
                  )}
                </div>
              </CardContent>
            </Card>
          );
        }
        return (
          <Card key={idx}>
            <CardContent className="pt-5">
              <pre className="overflow-x-auto rounded-md bg-muted p-3 font-mono text-xs">
                {JSON.stringify(op, null, 2)}
              </pre>
            </CardContent>
          </Card>
        );
      })}
    </div>
  );
}

export function ProposalDetailView({ id }: { id: string }) {
  const { refreshTypes, refreshBadges, navigate } = useHomestead();
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [proposal, setProposal] = useState<any>(null);
  const [reason, setReason] = useState("");
  const [busy, setBusy] = useState(false);

  const loadData = useCallback(async () => {
    setError("");
    try {
      const p = await api("GET", `proposals/${id}`);
      setProposal(p);
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setLoading(false);
    }
  }, [id]);

  useEffect(() => {
    setLoading(true);
    loadData();
  }, [loadData]);

  const handleApprove = async () => {
    setBusy(true);
    try {
      await api("POST", `proposals/${id}:approve`, {});
      await refreshTypes();
      await refreshBadges();
      toast.success("Proposal approved");
      await loadData();
    } catch (err: any) {
      toast.error(err?.message || "Could not approve proposal");
    } finally {
      setBusy(false);
    }
  };

  const handleReject = async () => {
    setBusy(true);
    try {
      await api("POST", `proposals/${id}:reject`, { reason });
      await refreshBadges();
      toast.success("Proposal turned down");
      await loadData();
    } catch (err: any) {
      toast.error(err?.message || "Could not turn down proposal");
    } finally {
      setBusy(false);
    }
  };

  const handleRejectAndRevise = async () => {
    setBusy(true);
    try {
      const feedback = reason.trim() || "Please revise this proposal.";
      await api("POST", `proposals/${id}:reject`, { reason: feedback });
      await refreshBadges();
      const proposalAppId = proposal?.preview?.app
        ? String(proposal.preview.app).replace(/^apps\//, "")
        : "";
      const revisePrompt = `Revise proposal "${proposal.title}" (${proposal.path}) based on admin feedback: ${feedback}`;
      navigate(
        `/studio?mode=${proposalAppId ? "change" : "build"}${
          proposalAppId ? `&app=${encodeURIComponent(proposalAppId)}` : ""
        }&prompt=${encodeURIComponent(revisePrompt)}`,
      );
    } catch (err: any) {
      toast.error(err?.message || "Could not turn down proposal");
      setBusy(false);
    }
  };

  const handleRevert = async () => {
    setBusy(true);
    try {
      await api("POST", `proposals/${id}:revert`, {});
      await refreshTypes();
      await refreshBadges();
      toast.success("Proposal undone");
      await loadData();
    } catch (err: any) {
      toast.error(err?.message || "Could not undo proposal");
    } finally {
      setBusy(false);
    }
  };

  if (loading) {
    return (
      <div className="space-y-6">
        <PageHeader title="Proposal" backHref="#/proposals" backLabel="Proposals" />
        <Skeleton className="h-44 w-full rounded-xl" />
      </div>
    );
  }

  if (error || !proposal) {
    return (
      <div className="space-y-4">
        <PageHeader title="Proposal" backHref="#/proposals" backLabel="Proposals" />
        <Alert variant="destructive">
          <AlertDescription>{error || "Proposal not found."}</AlertDescription>
        </Alert>
      </div>
    );
  }

  const renderPreview = () => {
    const p = proposal;
    if (p.preview && Array.isArray(p.preview.ops)) {
      return <OpsPreview ops={p.preview.ops} />;
    }
    if (p.kind === "schema_migration" && p.preview) {
      return <SchemaMigrationPreview preview={p.preview} />;
    }
    if (p.kind === "upsert_binding" && p.preview) {
      return <UpsertBindingPreview preview={p.preview} />;
    }
    if (p.kind === "source_install" && p.preview) {
      return (
        <Card>
          <CardContent className="space-y-2 pt-5">
            <p className="text-sm font-semibold text-foreground">
              Install one-way source: {p.preview.display_name || p.preview.id || ""}{" "}
              {p.preview.version || ""}
            </p>
            {Array.isArray(p.preview.capability_summary) && (
              <ul className="list-disc space-y-1 pl-5 text-sm text-muted-foreground">
                {p.preview.capability_summary.map((x: string, i: number) => (
                  <li key={i}>{x}</li>
                ))}
              </ul>
            )}
          </CardContent>
        </Card>
      );
    }
    if (p.kind === "app_install" && p.preview && p.preview.permissions) {
      const colls: any[] = Array.isArray(p.preview.collections) ? p.preview.collections : [];
      const fd = p.preview.file_diff || null;
      const hasFileDiff =
        fd &&
        ((fd.added && fd.added.length) ||
          (fd.modified && fd.modified.length) ||
          (fd.removed && fd.removed.length));
      const sbUrl = p.preview.sandbox_preview_url || null;

      return (
        <Card>
          <CardContent className="space-y-4 pt-5">
            <div className="flex flex-wrap items-center gap-2 text-sm">
              <span>
                <strong>
                  {p.preview.display_name} {p.preview.version}
                </strong>
                {p.preview.current_version ? ` (now ${p.preview.current_version})` : ""} will be
                able to:
              </span>
              {p.preview.remixed_from?.app_id && (
                <Badge variant="secondary">
                  Remixed from {p.preview.remixed_from.app_id}
                </Badge>
              )}
            </div>

            <ul className="list-disc space-y-1 pl-5 text-sm text-muted-foreground">
              {p.preview.permissions.map((x: string, i: number) => (
                <li key={i}>{x}</li>
              ))}
            </ul>

            {Array.isArray(p.preview.new_scopes) && p.preview.new_scopes.length > 0 && (
              <Alert className="border-amber-500/40 bg-amber-500/10 text-amber-950 dark:text-amber-200">
                <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
                <AlertDescription className="text-amber-900/90 dark:text-amber-200/90">
                  New permissions in this version: {p.preview.new_scopes.join(", ")}
                </AlertDescription>
              </Alert>
            )}

            {colls.length > 0 && (
              <div className="space-y-1.5">
                <p className="text-sm font-medium text-foreground">Collections it defines:</p>
                <ul className="list-disc space-y-1 pl-5 text-sm text-muted-foreground">
                  {colls.map((c: any) => (
                    <li key={c.name}>
                      <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs text-foreground">
                        {c.name}
                      </code>
                      {c.description ? ` — ${c.description}` : ""}
                    </li>
                  ))}
                </ul>
              </div>
            )}

            {hasFileDiff && (
              <div className="space-y-1.5">
                <p className="text-sm font-semibold text-foreground">Changed files</p>
                <div className="flex flex-wrap gap-1.5">
                  {(fd.added || []).map((f: string) => (
                    <Badge
                      key={`+${f}`}
                      variant="outline"
                      className="border-emerald-500/40 bg-emerald-500/10 font-mono text-emerald-700 dark:text-emerald-300"
                    >
                      + {f}
                    </Badge>
                  ))}
                  {(fd.modified || []).map((f: string) => (
                    <Badge
                      key={`~${f}`}
                      variant="outline"
                      className="border-amber-500/40 bg-amber-500/10 font-mono text-amber-700 dark:text-amber-300"
                    >
                      ~ {f}
                    </Badge>
                  ))}
                  {(fd.removed || []).map((f: string) => (
                    <Badge
                      key={`-${f}`}
                      variant="outline"
                      className="border-red-500/40 bg-red-500/10 font-mono text-red-700 dark:text-red-300"
                    >
                      - {f}
                    </Badge>
                  ))}
                </div>
              </div>
            )}

            {Array.isArray(p.preview.review) && p.preview.review.length > 0 && (
              <Alert className="border-amber-500/40 bg-amber-500/10 text-amber-950 dark:text-amber-200">
                <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
                <AlertTitle>The steward&apos;s notes</AlertTitle>
                <AlertDescription className="text-amber-900/90 dark:text-amber-200/90">
                  <ul className="list-disc space-y-1 pl-4">
                    {p.preview.review.map((n: any, i: number) => (
                      <li key={i}>{n.message}</li>
                    ))}
                  </ul>
                </AlertDescription>
              </Alert>
            )}

            {sbUrl && (
              <details className="pt-1">
                <summary className="cursor-pointer text-sm font-semibold text-foreground">
                  Try in sandbox
                </summary>
                <div className="mt-2 space-y-2">
                  <Button asChild size="sm" variant="outline">
                    <a href={sbUrl} target="_blank" rel="noopener noreferrer">
                      Open sandbox in new tab
                      <ExternalLink className="ml-1.5 size-3.5" />
                    </a>
                  </Button>
                  <iframe
                    src={sbUrl}
                    title={`${p.preview.display_name} sandbox preview`}
                    className="h-[460px] w-full rounded-lg border border-border bg-background"
                  />
                </div>
              </details>
            )}
          </CardContent>
        </Card>
      );
    }

    const changes = Array.isArray(p.preview)
      ? p.preview
      : p.preview && Array.isArray(p.preview.changes)
        ? p.preview.changes
        : null;
    if (changes) {
      return (
        <div className="space-y-3">
          {changes.map((c: any, idx: number) => (
            <Card key={idx}>
              <CardContent className="space-y-3 pt-5">
                <p className="text-sm">
                  <strong className="text-foreground">{title(c.op)} </strong>
                  <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs">
                    {c.path}
                  </code>
                </p>
                <div className="grid gap-3 sm:grid-cols-2">
                  {c.before && (
                    <div>
                      <p className="mb-1 text-xs font-medium text-muted-foreground">Before</p>
                      <pre className="overflow-x-auto rounded-md bg-muted p-2.5 font-mono text-xs">
                        {JSON.stringify(c.before, null, 2)}
                      </pre>
                    </div>
                  )}
                  {c.after && (
                    <div>
                      <p className="mb-1 text-xs font-medium text-muted-foreground">After</p>
                      <pre className="overflow-x-auto rounded-md bg-muted p-2.5 font-mono text-xs">
                        {JSON.stringify(c.after, null, 2)}
                      </pre>
                    </div>
                  )}
                </div>
              </CardContent>
            </Card>
          ))}
        </div>
      );
    }
    return (
      <Card>
        <CardContent className="pt-5">
          <pre className="overflow-x-auto rounded-md bg-muted p-3 font-mono text-xs">
            {JSON.stringify(p.preview, null, 2)}
          </pre>
        </CardContent>
      </Card>
    );
  };

  return (
    <div className="space-y-6">
      <PageHeader
        backHref="#/proposals"
        backLabel="Proposals"
        title={proposal.title}
        description={
          <span className="flex flex-wrap items-center gap-2">
            <Badge
              variant={
                proposal.state === "open"
                  ? "default"
                  : proposal.state === "rejected" || proposal.state === "failed"
                    ? "destructive"
                    : "secondary"
              }
            >
              {proposal.state}
            </Badge>
            <span>
              from {proposal.proposer} · {when(proposal.create_time)}
            </span>
          </span>
        }
      />

      {proposal.summary && <p className="text-sm text-foreground">{proposal.summary}</p>}

      <section className="space-y-3">
        <h2 className="text-lg font-semibold tracking-tight">What would change</h2>
        {renderPreview()}
      </section>

      {proposal.reason && (
        <p className="text-sm text-muted-foreground">Reason: {proposal.reason}</p>
      )}

      {proposal.state === "open" && (
        <Card>
          <CardContent className="space-y-4 pt-5">
            <div className="flex flex-wrap gap-2">
              <Button type="button" disabled={busy} onClick={handleApprove}>
                Approve
              </Button>
              <Button type="button" variant="outline" disabled={busy} onClick={handleReject}>
                Turn down
              </Button>
              {proposal.kind === "app_install" && (
                <Button
                  type="button"
                  variant="outline"
                  disabled={busy}
                  onClick={handleRejectAndRevise}
                >
                  Turn down &amp; send feedback to AI
                </Button>
              )}
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="proposal-reason">Feedback / why turn it down?</Label>
              <Input
                id="proposal-reason"
                value={reason}
                onChange={(e) => setReason(e.target.value)}
                placeholder="Optional"
              />
            </div>
          </CardContent>
        </Card>
      )}

      {proposal.state === "applied" && (
        <div>
          <Button type="button" variant="outline" disabled={busy} onClick={handleRevert}>
            <RotateCcw className="mr-1.5 size-4" />
            Undo
          </Button>
        </div>
      )}
    </div>
  );
}

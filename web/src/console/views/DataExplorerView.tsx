import { Fragment, useCallback, useEffect, useMemo, useState, type FormEvent } from "react";
import {
  ChevronRight,
  ChevronsDownUp,
  ChevronsUpDown,
  Copy,
  Database,
  Folder,
  FolderPlus,
  MoreHorizontal,
  Pencil,
  Plus,
  Search,
  ShieldCheck,
  Table2,
  Trash2,
  Users,
  X,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import {
  collectionDepth,
  collectionLeafSegment,
  encodePathSegments,
  prettyValue,
  when,
  wildcardListPath,
  words,
} from "@/lib/format";
import { cn } from "@/lib/utils";
import { useHomestead, type CollectionType } from "../context/HomesteadContext";
import { CollectionSchemaDialog } from "../components/CollectionSchemaDialog";
import { SchemaForm } from "../components/SchemaForm";
import { PageHeader } from "@/components/shared/page-header";
import { EmptyState } from "@/components/shared/empty-state";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import {
  Breadcrumb,
  BreadcrumbItem,
  BreadcrumbLink,
  BreadcrumbList,
  BreadcrumbPage,
  BreadcrumbSeparator,
} from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Field, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Separator } from "@/components/ui/separator";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

interface NormalizedField {
  name: string;
  kind: string;
  required: boolean;
  description: string;
  searchable?: boolean;
  values?: string[];
  collection?: string;
  of?: any;
  fields?: any[];
}

function normalizeFields(raw: any): NormalizedField[] {
  if (!raw) return [];
  const list: any[] = Array.isArray(raw)
    ? raw
    : Object.entries(raw).map(([name, def]) => ({ name, ...(def as any) }));
  return list
    .filter((f) => f && f.name)
    .map((f) => ({
      name: String(f.name),
      kind: String(f.kind || "string"),
      required: Boolean(f.required),
      description: String(f.description || ""),
      searchable: typeof f.searchable === "boolean" ? f.searchable : undefined,
      values: Array.isArray(f.values) ? f.values.map(String) : undefined,
      collection: f.collection || f.target ? String(f.collection || f.target) : undefined,
      of: f.of || f.item,
      fields: Array.isArray(f.fields) ? f.fields : undefined,
    }));
}

function formatKindLabel(spec: any): string {
  if (!spec) return "string";
  const kind = String(spec.kind || "string");
  if (kind === "array") {
    const inner = spec.of || spec.item;
    return inner ? `array<${formatKindLabel(inner)}>` : "array";
  }
  return kind;
}

function looksLikeCel(q: string): boolean {
  return /(==|!=|<=|>=|<|>|\bAND\b|\bOR\b|\bIN\b|\.contains\(|\.startsWith\()/i.test(q);
}

async function copyText(text: string, label = "Copied to clipboard") {
  try {
    await navigator.clipboard.writeText(text);
    toast.success(label);
  } catch {
    toast.error("Copy failed");
  }
}

interface DataExplorerViewProps {
  selectedName?: string;
  parentFilter?: string;
}

export function DataExplorerView({ selectedName, parentFilter }: DataExplorerViewProps) {
  const { types, navigate, refreshTypes } = useHomestead();
  const [counts, setCounts] = useState<Record<string, number>>({});
  const [loadingTree, setLoadingTree] = useState(true);
  const [treeQuery, setTreeQuery] = useState("");

  // Active collection + tab ("records" | "schema")
  const [activeCollection, setActiveCollection] = useState<string>(selectedName || "");
  const [activeTab, setActiveTab] = useState<"records" | "schema">("records");
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set());

  // Schema create/edit/delete dialogs
  const [createCollOpen, setCreateCollOpen] = useState(false);
  const [createDefaultParent, setCreateDefaultParent] = useState<string | undefined>(undefined);
  const [editSchemaOpen, setEditSchemaOpen] = useState(false);
  const [deleteOpen, setDeleteOpen] = useState(false);
  const [forceDelete, setForceDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);

  // Records pane state
  const [records, setRecords] = useState<any[]>([]);
  const [nextToken, setNextToken] = useState<string | null>(null);
  const [loadingRecords, setLoadingRecords] = useState(false);
  const [recordsError, setRecordsError] = useState("");
  const [recordSearch, setRecordSearch] = useState("");
  const [appliedRecordQuery, setAppliedRecordQuery] = useState("");

  // Create record dialog
  const [createRecordOpen, setCreateRecordOpen] = useState(false);
  const [selectedParentRecord, setSelectedParentRecord] = useState(parentFilter || "");
  const [parentOptions, setParentOptions] = useState<any[]>([]);

  const loadStats = useCallback(async () => {
    const [, stats] = await Promise.all([
      refreshTypes(),
      api<{ collections?: Record<string, number> }>("GET", "homestead/stats").catch(() => null),
    ]);
    setCounts(stats?.collections || {});
    setLoadingTree(false);
  }, [refreshTypes]);

  useEffect(() => {
    loadStats();
  }, [loadStats]);

  // Build parent -> children map in deterministic order (`users` last at root)
  const { childrenByParent, roots, typeByName } = useMemo(() => {
    const byName = new Map<string, CollectionType>();
    for (const t of types) byName.set(t.name, t);

    const byParent = new Map<string, CollectionType[]>();
    for (const t of types) {
      const parentKey = t.parent && byName.has(t.parent) ? t.parent : "";
      const list = byParent.get(parentKey) || [];
      list.push(t);
      byParent.set(parentKey, list);
    }

    for (const list of byParent.values()) {
      list.sort((a, b) => {
        if (a.name === "users" && b.name !== "users") return 1;
        if (b.name === "users" && a.name !== "users") return -1;
        return a.name.localeCompare(b.name);
      });
    }

    return {
      childrenByParent: byParent,
      roots: byParent.get("") || [],
      typeByName: byName,
    };
  }, [types]);

  // Sync active collection from route prop or pick sensible default
  useEffect(() => {
    if (selectedName) {
      setActiveCollection(selectedName);
      const parts = selectedName.split("/").filter(Boolean);
      if (parts.length > 1) {
        setExpanded((prev) => {
          const next = new Set(prev);
          for (let i = 1; i < parts.length; i++) {
            next.add(parts.slice(0, i).join("/"));
          }
          return next;
        });
      }
      return;
    }
    if (types.length > 0 && (!activeCollection || !typeByName.has(activeCollection))) {
      const first = roots[0]?.name || types[0]?.name || "";
      if (first) setActiveCollection(first);
    }
  }, [selectedName, types, roots, activeCollection, typeByName]);

  // Expand parent nodes on initial load
  useEffect(() => {
    if (types.length === 0) return;
    setExpanded((prev) => {
      if (prev.size > 0) return prev;
      const next = new Set<string>();
      for (const t of types) {
        if ((childrenByParent.get(t.name) || []).length > 0) {
          next.add(t.name);
        }
      }
      return next;
    });
  }, [types, childrenByParent]);

  const currentType = activeCollection ? typeByName.get(activeCollection) : undefined;
  const effectiveName = activeCollection;
  const leaf = collectionLeafSegment(effectiveName);
  const parentCollection =
    currentType?.parent ||
    (effectiveName.includes("/") ? effectiveName.split("/").slice(0, -1).join("/") : undefined);
  const childCollections = useMemo(
    () => (effectiveName ? childrenByParent.get(effectiveName) || [] : []),
    [childrenByParent, effectiveName],
  );
  const schemaFields = useMemo(() => normalizeFields(currentType?.fields), [currentType?.fields]);

  const listEndpoint = useMemo(() => {
    if (!effectiveName) return "";
    return parentFilter
      ? `${encodePathSegments(parentFilter)}/${encodeURIComponent(leaf)}`
      : wildcardListPath(effectiveName);
  }, [effectiveName, parentFilter, leaf]);

  const loadRecords = useCallback(
    async (pageToken?: string, query = appliedRecordQuery) => {
      if (!listEndpoint) {
        setRecords([]);
        setNextToken(null);
        return;
      }
      setLoadingRecords(true);
      setRecordsError("");
      try {
        const params = new URLSearchParams();
        params.set("max_page_size", "50");
        if (pageToken) params.set("page_token", pageToken);
        if (query && looksLikeCel(query)) {
          params.set("filter", query);
        }
        const res = await api<any>("GET", `${listEndpoint}?${params.toString()}`);
        let rows = res.results || [];
        if (query && !looksLikeCel(query)) {
          const needle = query.toLowerCase();
          rows = rows.filter((r: any) => JSON.stringify(r).toLowerCase().includes(needle));
        }
        setRecords(rows);
        setNextToken(res.next_page_token || null);
      } catch (e: any) {
        setRecordsError(e?.message || String(e));
      } finally {
        setLoadingRecords(false);
      }
    },
    [listEndpoint, appliedRecordQuery],
  );

  useEffect(() => {
    setRecordSearch("");
    setAppliedRecordQuery("");
    setSelectedParentRecord(parentFilter || "");
    if (effectiveName) {
      loadRecords(undefined, "");
    }
  }, [effectiveName, parentFilter]);

  useEffect(() => {
    if (!createRecordOpen || !parentCollection || parentFilter) return;
    let active = true;
    api<{ results?: any[] }>("GET", `${wildcardListPath(parentCollection)}?max_page_size=100`)
      .then((res) => {
        if (!active) return;
        const opts = res.results || [];
        setParentOptions(opts);
        if (!selectedParentRecord && opts.length > 0 && opts[0]?.path) {
          setSelectedParentRecord(opts[0].path);
        }
      })
      .catch(() => {
        if (active) setParentOptions([]);
      });
    return () => {
      active = false;
    };
  }, [createRecordOpen, parentCollection, parentFilter, selectedParentRecord]);

  const selectCollection = (name: string) => {
    setActiveCollection(name);
    const parts = name.split("/").filter(Boolean);
    if (parts.length > 1) {
      setExpanded((prev) => {
        const next = new Set(prev);
        for (let i = 1; i < parts.length; i++) {
          next.add(parts.slice(0, i).join("/"));
        }
        return next;
      });
    }
    navigate(`#/c/${name}`);
  };

  const toggleExpand = (name: string) => {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  };

  const allExpandableNames = useMemo(
    () => types.filter((t) => (childrenByParent.get(t.name) || []).length > 0).map((t) => t.name),
    [types, childrenByParent],
  );
  const allExpanded =
    allExpandableNames.length > 0 && allExpandableNames.every((n) => expanded.has(n));

  const matchesTreeQuery = useCallback(
    (t: CollectionType): boolean => {
      const q = treeQuery.trim().toLowerCase();
      if (!q) return true;
      const fields = normalizeFields(t.fields)
        .map((f) => f.name)
        .join(" ");
      return `${t.name} ${t.description || ""} ${fields}`.toLowerCase().includes(q);
    },
    [treeQuery],
  );

  const branchHasMatch = useCallback(
    (name: string): boolean => {
      const item = typeByName.get(name);
      if (item && matchesTreeQuery(item)) return true;
      return (childrenByParent.get(name) || []).some((ch) => branchHasMatch(ch.name));
    },
    [typeByName, childrenByParent, matchesTreeQuery],
  );

  const totalRecords = useMemo(
    () => types.reduce((sum, t) => sum + (Number(counts[t.name]) || 0), 0),
    [types, counts],
  );

  const handleDeleteCollection = async () => {
    if (!effectiveName) return;
    setDeleting(true);
    try {
      const qs = forceDelete ? "?force=true" : "";
      await api("DELETE", `types/${encodePathSegments(effectiveName)}${qs}`);
      toast.success(`Deleted collection "${effectiveName}"`);
      setDeleteOpen(false);
      await loadStats();
      setActiveCollection("");
      navigate("#/data");
    } catch (e: any) {
      toast.error(e?.message || "Could not delete collection");
    } finally {
      setDeleting(false);
    }
  };

  const handleRecordSearch = (e: FormEvent) => {
    e.preventDefault();
    const q = recordSearch.trim();
    setAppliedRecordQuery(q);
    loadRecords(undefined, q);
  };

  const renderTreeNodes = (parentKey: string) => {
    const items = (childrenByParent.get(parentKey) || []).filter((t) => branchHasMatch(t.name));
    if (items.length === 0) return null;

    return (
      <ul
        role={parentKey === "" ? "tree" : "group"}
        aria-label={parentKey === "" ? "Collections" : undefined}
        className="flex flex-col gap-0.5"
      >
        {items.map((t) => {
          const kids = childrenByParent.get(t.name) || [];
          const hasKids = kids.length > 0;
          const isOpen = treeQuery.trim() ? true : expanded.has(t.name);
          const isSelected = effectiveName === t.name;
          const seg = collectionLeafSegment(t.name);
          const count = counts[t.name] ?? 0;

          return (
            <li
              key={t.name}
              role="treeitem"
              aria-expanded={hasKids ? isOpen : undefined}
              aria-selected={isSelected}
              className="min-w-0"
            >
              <div
                className={cn(
                  "group flex items-center gap-1 rounded-md px-1.5 py-1 text-xs transition-colors",
                  isSelected
                    ? "bg-accent text-accent-foreground font-medium"
                    : "text-muted-foreground hover:bg-muted/70 hover:text-foreground",
                )}
              >
                {hasKids ? (
                  <button
                    type="button"
                    onClick={() => toggleExpand(t.name)}
                    aria-label={isOpen ? `Collapse ${seg}` : `Expand ${seg}`}
                    className="inline-flex size-5 shrink-0 items-center justify-center rounded hover:bg-background/70"
                  >
                    <ChevronRight
                      className={cn("size-3.5 transition-transform duration-150", isOpen && "rotate-90")}
                    />
                  </button>
                ) : (
                  <span className="inline-block w-5 shrink-0" aria-hidden="true" />
                )}
                <button
                  type="button"
                  title={t.name}
                  onClick={() => selectCollection(t.name)}
                  className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                >
                  {t.name === "users" ? (
                    <Users className="size-3.5 shrink-0 opacity-75" />
                  ) : hasKids ? (
                    <Folder className="size-3.5 shrink-0 text-primary" />
                  ) : (
                    <Table2 className="size-3.5 shrink-0 opacity-75" />
                  )}
                  <span className="truncate font-mono">{seg}</span>
                  <span className="ml-auto pl-1.5 font-mono text-[11px] tabular-nums opacity-65">
                    {count}
                  </span>
                </button>
              </div>
              {hasKids && isOpen && (
                <div className="mt-0.5 ml-3 border-l border-border pl-2">
                  {renderTreeNodes(t.name)}
                </div>
              )}
            </li>
          );
        })}
      </ul>
    );
  };

  const columns = schemaFields.slice(0, 5).map((f) => f.name);
  const showParentColumn = Boolean(parentCollection && !parentFilter);
  const depth = effectiveName ? collectionDepth(effectiveName) : 0;
  const recordCount = counts[effectiveName] ?? records.length;
  const endpointPath = effectiveName ? `/v1/${wildcardListPath(effectiveName)}` : "";
  const policy = currentType?.policy;
  const verbRules = useMemo(() => {
    if (!policy || typeof policy !== "object") return [];
    const verbs = ["read", "create", "update", "delete"] as const;
    return verbs
      .map((verb) => ({ verb, rule: policy[verb] }))
      .filter(({ rule }) => rule && (rule.allow || rule.deny || rule.require_proposal));
  }, [policy]);
  const fieldPolicyEntries = useMemo(() => {
    if (!policy?.fields || typeof policy.fields !== "object") return [];
    return Object.entries(policy.fields) as Array<
      [string, { read?: string; write?: string; require_proposal?: string }]
    >;
  }, [policy]);

  const crumbs = useMemo(() => {
    if (!effectiveName) return [];
    const segs = effectiveName.split("/").filter(Boolean);
    return segs.map((seg, idx) => ({
      seg,
      full: segs.slice(0, idx + 1).join("/"),
    }));
  }, [effectiveName]);

  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title="Data"
        description={
          loadingTree
            ? "Loading collections…"
            : `${types.length} ${types.length === 1 ? "collection" : "collections"} · ${totalRecords.toLocaleString()} ${totalRecords === 1 ? "record" : "records"}`
        }
        actions={
          <Button
            type="button"
            size="sm"
            onClick={() => {
              setCreateDefaultParent(undefined);
              setCreateCollOpen(true);
            }}
          >
            <Plus data-icon="inline-start" />
            New Collection
          </Button>
        }
      />

      {loadingTree ? (
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-[264px_minmax(0,1fr)]">
          <Skeleton className="h-80 w-full" />
          <Skeleton className="h-80 w-full" />
        </div>
      ) : types.length === 0 ? (
        <EmptyState
          icon={<Database className="size-5 text-muted-foreground" />}
          title="No collections yet"
          detail="Create your first collection to define a schema and store records."
          action={
            <Button
              onClick={() => {
                setCreateDefaultParent(undefined);
                setCreateCollOpen(true);
              }}
            >
              <Plus data-icon="inline-start" />
              New Collection
            </Button>
          }
        />
      ) : (
        <div className="grid grid-cols-1 items-start gap-4 lg:grid-cols-[264px_minmax(0,1fr)]">
          {/* Left Pane: Collapsible Collection Tree */}
          <Card className="gap-0 py-0 lg:sticky lg:top-6">
            <CardHeader className="flex flex-row items-center justify-between gap-2 border-b border-border px-3 py-2.5">
              <span className="text-xs font-semibold tracking-tight text-foreground">
                Collections
              </span>
              <div className="flex items-center gap-1">
                {allExpandableNames.length > 0 && (
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon"
                    className="size-6 text-muted-foreground hover:text-foreground"
                    title={allExpanded ? "Collapse all" : "Expand all"}
                    aria-label={allExpanded ? "Collapse all collections" : "Expand all collections"}
                    onClick={() => {
                      if (allExpanded) {
                        setExpanded(new Set());
                      } else {
                        setExpanded(new Set(allExpandableNames));
                      }
                    }}
                  >
                    {allExpanded ? (
                      <ChevronsDownUp className="size-3.5" />
                    ) : (
                      <ChevronsUpDown className="size-3.5" />
                    )}
                  </Button>
                )}
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="size-6 text-muted-foreground hover:text-foreground"
                  title="New collection"
                  aria-label="New collection"
                  onClick={() => {
                    setCreateDefaultParent(undefined);
                    setCreateCollOpen(true);
                  }}
                >
                  <Plus className="size-3.5" />
                </Button>
              </div>
            </CardHeader>

            <CardContent className="flex flex-col gap-2.5 p-2.5">
              <search>
                <div className="relative">
                  <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
                  <Input
                    type="search"
                    value={treeQuery}
                    onChange={(e) => setTreeQuery(e.target.value)}
                    placeholder="Filter tree…"
                    aria-label="Filter collections"
                    className="h-8 pl-8 text-xs"
                  />
                </div>
              </search>

              <div className="max-h-[60vh] overflow-x-auto overflow-y-auto pr-0.5">
                {renderTreeNodes("") || (
                  <p className="px-2 py-4 text-center text-xs text-muted-foreground">
                    No matching collections.
                  </p>
                )}
              </div>
            </CardContent>
          </Card>

          {/* Right Pane: Focused Collection Inspector with Data / Schema tabs */}
          {effectiveName ? (
            <Tabs
              value={activeTab}
              onValueChange={(v) => setActiveTab(v as "records" | "schema")}
              className="min-w-0"
            >
              <Card className="gap-0 py-0">
                <CardHeader className="flex flex-col gap-3 border-b border-border px-5 pt-4 pb-3">
                  {/* Top Row: Breadcrumb + Single Primary CTA + Overflow Menu */}
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="flex min-w-0 flex-col gap-1">
                      <Breadcrumb>
                        <BreadcrumbList className="font-mono text-xs">
                          <BreadcrumbItem>
                            <BreadcrumbLink href="#/data">data</BreadcrumbLink>
                          </BreadcrumbItem>
                          {crumbs.map((cr, idx) => {
                            const isLast = idx === crumbs.length - 1;
                            return (
                              <Fragment key={cr.full}>
                                <BreadcrumbSeparator />
                                <BreadcrumbItem>
                                  {isLast ? (
                                    <BreadcrumbPage className="text-sm font-semibold text-foreground">
                                      {cr.seg}
                                    </BreadcrumbPage>
                                  ) : (
                                    <BreadcrumbLink
                                      href={`#/c/${cr.full}`}
                                      onClick={(e) => {
                                        e.preventDefault();
                                        selectCollection(cr.full);
                                      }}
                                    >
                                      {cr.seg}
                                    </BreadcrumbLink>
                                  )}
                                </BreadcrumbItem>
                              </Fragment>
                            );
                          })}
                        </BreadcrumbList>
                      </Breadcrumb>
                      {currentType?.description && (
                        <p className="text-xs text-muted-foreground">{currentType.description}</p>
                      )}
                    </div>

                    <div className="flex items-center gap-1.5 shrink-0">
                      {activeTab === "records" ? (
                        <Button type="button" size="sm" onClick={() => setCreateRecordOpen(true)}>
                          <Plus data-icon="inline-start" />
                          New {words(leaf).replace(/s$/, "")}
                        </Button>
                      ) : effectiveName !== "users" && currentType ? (
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          onClick={() => setEditSchemaOpen(true)}
                        >
                          <Pencil data-icon="inline-start" />
                          Edit schema
                        </Button>
                      ) : null}

                      <DropdownMenu>
                        <DropdownMenuTrigger asChild>
                          <Button
                            type="button"
                            variant="outline"
                            size="icon"
                            className="size-8"
                            aria-label="Collection actions"
                          >
                            <MoreHorizontal className="size-4" />
                          </Button>
                        </DropdownMenuTrigger>
                        <DropdownMenuContent align="end" className="w-48">
                          <DropdownMenuGroup>
                            <DropdownMenuItem
                              onSelect={() => copyText(endpointPath, "Endpoint path copied")}
                            >
                              <Copy className="size-3.5" />
                              Copy endpoint
                            </DropdownMenuItem>
                            {depth < 5 && (
                              <DropdownMenuItem
                                onSelect={() => {
                                  setCreateDefaultParent(effectiveName);
                                  setCreateCollOpen(true);
                                }}
                              >
                                <FolderPlus className="size-3.5" />
                                Add subcollection
                              </DropdownMenuItem>
                            )}
                            {effectiveName !== "users" && currentType && (
                              <DropdownMenuItem onSelect={() => setEditSchemaOpen(true)}>
                                <Pencil className="size-3.5" />
                                Edit schema &amp; policy
                              </DropdownMenuItem>
                            )}
                          </DropdownMenuGroup>
                          {effectiveName !== "users" && currentType && (
                            <>
                              <DropdownMenuSeparator />
                              <DropdownMenuGroup>
                                <DropdownMenuItem
                                  variant="destructive"
                                  onSelect={() => {
                                    setForceDelete(records.length > 0);
                                    setDeleteOpen(true);
                                  }}
                                >
                                  <Trash2 className="size-3.5" />
                                  Delete collection
                                </DropdownMenuItem>
                              </DropdownMenuGroup>
                            </>
                          )}
                        </DropdownMenuContent>
                      </DropdownMenu>
                    </div>
                  </div>

                  {/* Second Row: Data / Schema Switcher */}
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <TabsList>
                      <TabsTrigger value="records" className="gap-1.5 text-xs">
                        <span>Data</span>
                        <span className="font-mono text-[11px] tabular-nums text-muted-foreground">
                          {recordCount.toLocaleString()}
                        </span>
                      </TabsTrigger>
                      <TabsTrigger value="schema" className="gap-1.5 text-xs">
                        <span>Schema</span>
                        <span className="font-mono text-[11px] tabular-nums text-muted-foreground">
                          {schemaFields.length}
                        </span>
                      </TabsTrigger>
                    </TabsList>

                    {parentFilter && (
                      <div className="flex items-center gap-2 rounded-md border border-border bg-muted/40 px-2.5 py-1 text-xs">
                        <span className="text-muted-foreground">
                          Parent:{" "}
                          <a
                            href={`#/r/${parentFilter}`}
                            className="font-mono font-medium text-primary hover:underline"
                          >
                            {parentFilter}
                          </a>
                        </span>
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          className="h-5 gap-1 px-1.5 text-[11px]"
                          onClick={() => navigate(`#/c/${effectiveName}`)}
                        >
                          <X className="size-3" />
                          Clear
                        </Button>
                      </div>
                    )}
                  </div>
                </CardHeader>

                {/* TAB 1: DATA (RECORDS) */}
                <TabsContent value="records" className="m-0">
                  <CardContent className="flex flex-col gap-4 p-5">
                    <search>
                      <form onSubmit={handleRecordSearch} className="flex gap-2">
                        <div className="relative flex-1">
                          <Search className="pointer-events-none absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-muted-foreground" />
                          <Input
                            type="search"
                            value={recordSearch}
                            onChange={(e) => setRecordSearch(e.target.value)}
                            placeholder='Search records or CEL filter (e.g. status == "open")…'
                            aria-label="Filter records"
                            className="h-9 pl-9 text-xs"
                          />
                        </div>
                        <Button type="submit" variant="secondary" size="sm" className="h-9">
                          Filter
                        </Button>
                        {appliedRecordQuery && (
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            className="h-9"
                            onClick={() => {
                              setRecordSearch("");
                              setAppliedRecordQuery("");
                              loadRecords(undefined, "");
                            }}
                          >
                            Clear
                          </Button>
                        )}
                      </form>
                    </search>

                    {recordsError && (
                      <Alert variant="destructive">
                        <AlertDescription>{recordsError}</AlertDescription>
                      </Alert>
                    )}

                    {loadingRecords ? (
                      <div className="flex flex-col gap-2">
                        <Skeleton className="h-9 w-full" />
                        <Skeleton className="h-9 w-full" />
                        <Skeleton className="h-9 w-full" />
                      </div>
                    ) : records.length === 0 ? (
                      <EmptyState
                        icon={<Table2 className="size-5 text-muted-foreground" />}
                        title={`No ${words(leaf)} yet`}
                        detail={
                          appliedRecordQuery
                            ? "Try clearing or adjusting your filter."
                            : "Create a record to start populating this collection."
                        }
                        action={
                          !appliedRecordQuery && (
                            <Button size="sm" onClick={() => setCreateRecordOpen(true)}>
                              <Plus data-icon="inline-start" />
                              New {words(leaf).replace(/s$/, "")}
                            </Button>
                          )
                        }
                      />
                    ) : (
                      <div className="overflow-x-auto rounded-md border border-border">
                        <Table>
                          <TableHeader>
                            <TableRow>
                              <TableHead>ID</TableHead>
                              {showParentColumn && <TableHead>Parent</TableHead>}
                              {columns.map((c) => (
                                <TableHead key={c} className="capitalize">
                                  {words(c)}
                                </TableHead>
                              ))}
                              <TableHead className="text-right">Updated</TableHead>
                            </TableRow>
                          </TableHeader>
                          <TableBody>
                            {records.map((r) => {
                              const recData = r.data || r;
                              const recPath = r.path || `${effectiveName}/${r.id}`;
                              return (
                                <TableRow
                                  key={recPath}
                                  className="cursor-pointer"
                                  onClick={() => navigate(`#/r/${recPath}`)}
                                >
                                  <TableCell className="font-mono text-xs font-medium text-primary">
                                    <a
                                      href={`#/r/${recPath}`}
                                      onClick={(e) => e.stopPropagation()}
                                      className="hover:underline"
                                    >
                                      {r.id}
                                    </a>
                                  </TableCell>
                                  {showParentColumn && (
                                    <TableCell className="font-mono text-xs text-muted-foreground">
                                      {r.parent ? (
                                        <a
                                          href={`#/r/${r.parent}`}
                                          onClick={(e) => e.stopPropagation()}
                                          className="text-primary hover:underline"
                                        >
                                          {r.parent}
                                        </a>
                                      ) : (
                                        "—"
                                      )}
                                    </TableCell>
                                  )}
                                  {columns.map((c) => (
                                    <TableCell key={c} className="max-w-xs truncate text-xs">
                                      {prettyValue(recData[c]) || (
                                        <span className="text-muted-foreground">—</span>
                                      )}
                                    </TableCell>
                                  ))}
                                  <TableCell className="text-right text-xs tabular-nums text-muted-foreground">
                                    {when(r.update_time)}
                                  </TableCell>
                                </TableRow>
                              );
                            })}
                          </TableBody>
                        </Table>
                      </div>
                    )}

                    {nextToken && (
                      <div className="flex justify-center">
                        <Button variant="outline" size="sm" onClick={() => loadRecords(nextToken)}>
                          Load next page
                        </Button>
                      </div>
                    )}
                  </CardContent>
                </TabsContent>

                {/* TAB 2: SCHEMA */}
                <TabsContent value="schema" className="m-0">
                  <CardContent className="flex flex-col gap-6 p-5">
                    {/* Collection Metadata Strip */}
                    <div className="grid grid-cols-2 gap-3 rounded-lg border border-border bg-muted/25 p-3.5 text-xs sm:grid-cols-4">
                      <div className="flex flex-col gap-0.5 min-w-0">
                        <span className="text-[11px] text-muted-foreground">Canonical key</span>
                        <code className="truncate font-mono font-medium text-foreground">
                          {effectiveName}
                        </code>
                      </div>
                      <div className="flex flex-col gap-0.5 min-w-0">
                        <span className="text-[11px] text-muted-foreground">Singular / Prefix</span>
                        <div className="flex items-center gap-1.5 font-mono text-foreground">
                          <span className="truncate">{currentType?.type_name || leaf}</span>
                          {currentType?.id_prefix && (
                            <Badge variant="outline" className="h-4 px-1 font-mono text-[10px] font-normal">
                              {currentType.id_prefix}
                            </Badge>
                          )}
                        </div>
                      </div>
                      <div className="flex flex-col gap-0.5 min-w-0">
                        <span className="text-[11px] text-muted-foreground">Parent</span>
                        {parentCollection ? (
                          <button
                            type="button"
                            onClick={() => selectCollection(parentCollection)}
                            className="truncate text-left font-mono text-primary hover:underline"
                          >
                            {parentCollection}
                          </button>
                        ) : (
                          <span className="text-muted-foreground">Top-level (L1)</span>
                        )}
                      </div>
                      <div className="flex flex-col gap-0.5 min-w-0">
                        <span className="text-[11px] text-muted-foreground">AEP endpoint</span>
                        <button
                          type="button"
                          onClick={() => copyText(endpointPath, "Endpoint path copied")}
                          className="inline-flex items-center gap-1 truncate text-left font-mono text-foreground hover:text-primary"
                          title={`Copy ${endpointPath}`}
                        >
                          <span className="truncate">{endpointPath}</span>
                          <Copy className="size-3 shrink-0 text-muted-foreground" />
                        </button>
                      </div>
                    </div>

                    {/* Declared Fields Table */}
                    <div className="flex flex-col gap-2.5">
                      <div className="flex items-center justify-between gap-2">
                        <h2 className="text-sm font-semibold text-foreground">
                          Fields ({schemaFields.length})
                        </h2>
                        {effectiveName === "users" && (
                          <Badge variant="outline" className="text-[11px] font-normal">
                            Built-in schema
                          </Badge>
                        )}
                      </div>

                      {schemaFields.length === 0 ? (
                        <p className="rounded-md border border-dashed border-border p-4 text-center text-xs text-muted-foreground">
                          No declared fields on this collection.
                        </p>
                      ) : (
                        <div className="overflow-x-auto rounded-md border border-border">
                          <Table>
                            <TableHeader>
                              <TableRow>
                                <TableHead>Field</TableHead>
                                <TableHead>Type</TableHead>
                                <TableHead>Constraints</TableHead>
                                <TableHead>Description</TableHead>
                              </TableRow>
                            </TableHeader>
                            <TableBody>
                              {schemaFields.map((f) => (
                                <TableRow key={f.name}>
                                  <TableCell className="font-mono text-xs font-medium text-foreground">
                                    <div className="flex items-center gap-1.5">
                                      <span>{f.name}</span>
                                      {f.required && (
                                        <Badge variant="secondary" className="h-4 px-1 font-sans text-[10px] font-medium">
                                          required
                                        </Badge>
                                      )}
                                      {f.searchable === false && (
                                        <Badge variant="outline" className="h-4 px-1 font-sans text-[10px] font-normal text-muted-foreground">
                                          unindexed
                                        </Badge>
                                      )}
                                    </div>
                                  </TableCell>
                                  <TableCell>
                                    <Badge variant="outline" className="font-mono text-[11px] font-normal">
                                      {formatKindLabel(f)}
                                    </Badge>
                                  </TableCell>
                                  <TableCell className="text-xs">
                                    {f.kind === "enum" && f.values && f.values.length > 0 ? (
                                      <div className="flex flex-wrap gap-1">
                                        {f.values.map((v) => (
                                          <code
                                            key={v}
                                            className="rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-foreground"
                                          >
                                            {v}
                                          </code>
                                        ))}
                                      </div>
                                    ) : f.kind === "reference" && f.collection ? (
                                      typeByName.has(f.collection) ? (
                                        <button
                                          type="button"
                                          onClick={() => selectCollection(f.collection!)}
                                          className="font-mono text-primary hover:underline"
                                        >
                                          → {f.collection}
                                        </button>
                                      ) : (
                                        <code className="font-mono text-muted-foreground">
                                          → {f.collection}
                                        </code>
                                      )
                                    ) : f.kind === "object" && f.fields && f.fields.length > 0 ? (
                                      <div className="flex flex-wrap gap-1">
                                        {f.fields.map((sub: any) => (
                                          <code
                                            key={sub.name}
                                            className="rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground"
                                          >
                                            {sub.name}: {formatKindLabel(sub)}
                                          </code>
                                        ))}
                                      </div>
                                    ) : (
                                      <span className="text-muted-foreground">—</span>
                                    )}
                                  </TableCell>
                                  <TableCell className="max-w-xs text-xs text-muted-foreground">
                                    {f.description || "—"}
                                  </TableCell>
                                </TableRow>
                              ))}
                            </TableBody>
                          </Table>
                        </div>
                      )}
                    </div>

                    {/* Subcollections */}
                    <div className="flex flex-col gap-2.5">
                      <div className="flex items-center justify-between gap-2">
                        <h2 className="text-sm font-semibold text-foreground">
                          Subcollections ({childCollections.length})
                        </h2>
                        {depth < 5 && (
                          <Button
                            type="button"
                            variant="outline"
                            size="sm"
                            onClick={() => {
                              setCreateDefaultParent(effectiveName);
                              setCreateCollOpen(true);
                            }}
                          >
                            <FolderPlus data-icon="inline-start" />
                            Add subcollection
                          </Button>
                        )}
                      </div>

                      {childCollections.length === 0 ? (
                        <p className="text-xs text-muted-foreground">
                          No nested subcollections under <code className="font-mono">{effectiveName}</code>.
                        </p>
                      ) : (
                        <div className="overflow-x-auto rounded-md border border-border">
                          <Table>
                            <TableHeader>
                              <TableRow>
                                <TableHead>Subcollection</TableHead>
                                <TableHead className="text-right">Fields</TableHead>
                                <TableHead className="text-right">Records</TableHead>
                              </TableRow>
                            </TableHeader>
                            <TableBody>
                              {childCollections.map((child) => {
                                const cFields = normalizeFields(child.fields);
                                const cCount = counts[child.name] ?? 0;
                                return (
                                  <TableRow
                                    key={child.name}
                                    className="cursor-pointer"
                                    onClick={() => selectCollection(child.name)}
                                  >
                                    <TableCell>
                                      <div className="flex items-center gap-2">
                                        <Folder className="size-3.5 text-primary" />
                                        <span className="font-mono text-xs font-medium text-foreground">
                                          {child.name}
                                        </span>
                                      </div>
                                    </TableCell>
                                    <TableCell className="text-right font-mono text-xs tabular-nums text-muted-foreground">
                                      {cFields.length}
                                    </TableCell>
                                    <TableCell className="text-right font-mono text-xs tabular-nums text-muted-foreground">
                                      {cCount.toLocaleString()}
                                    </TableCell>
                                  </TableRow>
                                );
                              })}
                            </TableBody>
                          </Table>
                        </div>
                      )}
                    </div>

                    <Separator />

                    {/* Access & Proposal Policy */}
                    <div className="flex flex-col gap-3">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex items-center gap-2">
                          <ShieldCheck className="size-4 text-primary" />
                          <h2 className="text-sm font-semibold text-foreground">
                            Access &amp; Proposal Policy
                          </h2>
                          <Badge variant="outline" className="font-mono text-[11px] font-normal">
                            {policy?.default_posture || "baseline"}
                          </Badge>
                        </div>
                        {effectiveName !== "users" && currentType && (
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            className="h-7 text-xs"
                            onClick={() => setEditSchemaOpen(true)}
                          >
                            Edit policy
                          </Button>
                        )}
                      </div>

                      {verbRules.length === 0 && fieldPolicyEntries.length === 0 ? (
                        <p className="text-xs text-muted-foreground">
                          No custom CEL rules configured. Access uses the{" "}
                          <code className="font-mono">{policy?.default_posture || "default baseline"}</code>{" "}
                          posture plus explicit grants.
                        </p>
                      ) : (
                        <div className="flex flex-col gap-3">
                          {verbRules.length > 0 && (
                            <div className="overflow-x-auto rounded-md border border-border">
                              <Table>
                                <TableHeader>
                                  <TableRow>
                                    <TableHead className="w-24">Verb</TableHead>
                                    <TableHead>allow</TableHead>
                                    <TableHead>deny</TableHead>
                                    <TableHead>require_proposal</TableHead>
                                  </TableRow>
                                </TableHeader>
                                <TableBody>
                                  {verbRules.map(({ verb, rule }) => (
                                    <TableRow key={verb}>
                                      <TableCell className="font-mono text-xs font-medium">
                                        {verb}
                                      </TableCell>
                                      <TableCell className="font-mono text-xs text-muted-foreground">
                                        {rule.allow || "—"}
                                      </TableCell>
                                      <TableCell className="font-mono text-xs text-muted-foreground">
                                        {rule.deny || "—"}
                                      </TableCell>
                                      <TableCell className="font-mono text-xs text-muted-foreground">
                                        {rule.require_proposal || "—"}
                                      </TableCell>
                                    </TableRow>
                                  ))}
                                </TableBody>
                              </Table>
                            </div>
                          )}

                          {fieldPolicyEntries.length > 0 && (
                            <div className="overflow-x-auto rounded-md border border-border">
                              <Table>
                                <TableHeader>
                                  <TableRow>
                                    <TableHead className="w-32">Field rule</TableHead>
                                    <TableHead>read</TableHead>
                                    <TableHead>write</TableHead>
                                    <TableHead>require_proposal</TableHead>
                                  </TableRow>
                                </TableHeader>
                                <TableBody>
                                  {fieldPolicyEntries.map(([fname, fp]) => (
                                    <TableRow key={fname}>
                                      <TableCell className="font-mono text-xs font-medium">
                                        {fname}
                                      </TableCell>
                                      <TableCell className="font-mono text-xs text-muted-foreground">
                                        {fp.read || "—"}
                                      </TableCell>
                                      <TableCell className="font-mono text-xs text-muted-foreground">
                                        {fp.write || "—"}
                                      </TableCell>
                                      <TableCell className="font-mono text-xs text-muted-foreground">
                                        {fp.require_proposal || "—"}
                                      </TableCell>
                                    </TableRow>
                                  ))}
                                </TableBody>
                              </Table>
                            </div>
                          )}
                        </div>
                      )}
                    </div>

                    <p className="text-[11px] text-muted-foreground">
                      System envelope fields on every record:{" "}
                      <code className="font-mono">
                        path, id, parent, owner, created_by, create_time, update_time, etag, ext
                      </code>
                    </p>
                  </CardContent>
                </TabsContent>
              </Card>
            </Tabs>
          ) : (
            <EmptyState
              icon={<Database className="size-5 text-muted-foreground" />}
              title="Select a collection"
              detail="Pick a collection from the tree on the left to inspect its data and schema."
            />
          )}
        </div>
      )}

      {/* Create Collection Dialog */}
      <CollectionSchemaDialog
        open={createCollOpen}
        onOpenChange={setCreateCollOpen}
        defaultParent={createDefaultParent}
        onSaved={async (createdName) => {
          await loadStats();
          if (createdName) {
            selectCollection(createdName);
          }
        }}
      />

      {/* Edit Schema Dialog */}
      <CollectionSchemaDialog
        open={editSchemaOpen}
        onOpenChange={setEditSchemaOpen}
        initial={currentType}
        onSaved={async () => {
          await loadStats();
        }}
      />

      {/* Delete Collection Confirmation */}
      <AlertDialog open={deleteOpen} onOpenChange={setDeleteOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete "{effectiveName}" collection?</AlertDialogTitle>
            <AlertDialogDescription>
              This removes the collection schema from Homestead. Parent collections cannot be deleted while subcollections exist.
            </AlertDialogDescription>
          </AlertDialogHeader>
          {records.length > 0 && (
            <div className="flex items-start gap-2.5 rounded-md border border-destructive/30 bg-destructive/5 p-3">
              <Checkbox
                id="force-delete-coll"
                checked={forceDelete}
                onCheckedChange={(v) => setForceDelete(Boolean(v))}
                className="mt-0.5"
              />
              <Label htmlFor="force-delete-coll" className="cursor-pointer text-xs font-normal leading-snug">
                Force delete even though this collection currently has live records
              </Label>
            </div>
          )}
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={deleting}
              onClick={(e) => {
                e.preventDefault();
                handleDeleteCollection();
              }}
            >
              {deleting ? "Deleting…" : "Delete collection"}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      {/* Create Record Dialog */}
      <Dialog open={createRecordOpen} onOpenChange={setCreateRecordOpen}>
        <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>New {words(leaf).replace(/s$/, "")}</DialogTitle>
            {parentFilter && (
              <DialogDescription>
                Creating under <code className="font-mono">{parentFilter}</code>
              </DialogDescription>
            )}
          </DialogHeader>
          {parentCollection && !parentFilter && (
            <Field className="pb-2">
              <FieldLabel htmlFor="create-parent-record">
                Parent record ({parentCollection})
              </FieldLabel>
              {parentOptions.length > 0 ? (
                <Select value={selectedParentRecord} onValueChange={setSelectedParentRecord}>
                  <SelectTrigger id="create-parent-record" className="w-full font-mono text-xs">
                    <SelectValue placeholder="Select a parent record…" />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectGroup>
                      {parentOptions.map((p) => {
                        const label = p.title || p.name || p.display_name || p.id;
                        return (
                          <SelectItem key={p.path} value={p.path} className="font-mono text-xs">
                            {p.path} {label && label !== p.id ? `(${label})` : ""}
                          </SelectItem>
                        );
                      })}
                    </SelectGroup>
                  </SelectContent>
                </Select>
              ) : (
                <Input
                  id="create-parent-record"
                  value={selectedParentRecord}
                  onChange={(e) => setSelectedParentRecord(e.target.value)}
                  placeholder={`${parentCollection}/...`}
                  className="font-mono text-xs"
                />
              )}
            </Field>
          )}
          <SchemaForm
            type={currentType}
            submitLabel="Create"
            onCancel={() => setCreateRecordOpen(false)}
            onSubmit={async (payload) => {
              const effectiveParent = parentFilter || selectedParentRecord.trim();
              if (parentCollection && !effectiveParent) {
                toast.error(`Select a parent record in ${parentCollection}`);
                return;
              }
              const postEndpoint = parentCollection
                ? `${encodePathSegments(effectiveParent)}/${encodeURIComponent(leaf)}`
                : encodePathSegments(effectiveName);
              const created = await api<any>("POST", postEndpoint, payload);
              toast.success("Record created");
              setCreateRecordOpen(false);
              navigate(`#/r/${created.path || `${effectiveName}/${created.id}`}`);
            }}
          />
        </DialogContent>
      </Dialog>
    </div>
  );
}

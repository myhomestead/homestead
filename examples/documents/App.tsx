import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  CheckCircle2,
  Download,
  FileText,
  FolderOpen,
  Image as ImageIcon,
  Plus,
  Search,
  Sparkles,
  Trash2,
  Upload,
} from "lucide-react";
import { toast } from "@homestead/ui";
import { connect as connectHomestead } from "@homestead/sdk";
type HomesteadClient = any;
type HomesteadRecord = any;
import { applyTheme } from "@homestead/ui";
import { cn } from "@homestead/ui";
import { Button } from "@homestead/ui";
import { Card, CardContent, CardHeader, CardTitle } from "@homestead/ui";
import { Badge } from "@homestead/ui";
import { Input } from "@homestead/ui";
import { Textarea } from "@homestead/ui";
import { Label } from "@homestead/ui";
import { Alert, AlertDescription } from "@homestead/ui";
import { Skeleton } from "@homestead/ui";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@homestead/ui";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@homestead/ui";
import { Toaster } from "@homestead/ui";
import { EmptyState } from "@homestead/ui";

interface DocumentData {
  title: string;
  title_edited?: boolean;
  file: string;
  mime_type?: string;
  file_name?: string;
  doc_type?: string;
  parse_status?: "pending" | "parsed" | "unmatched" | "failed";
  confidence?: number;
  summary?: string | null;
  merchant_or_org?: string | null;
  document_date?: string | null;
  amount?: number | null;
  tax_year?: number | null;
  category?: string | null;
  person_name?: string | null;
  organization_ein?: string | null;
  description_of_property?: string | null;
  goods_or_services?: string | null;
  donor_advised_fund?: string | null;
  tags?: string[];
  collections?: string[];
  people?: string[];
  notes?: string | null;
  ext?: {
    receipts?: {
      linked_resource?: string;
      label?: string;
    };
  };
}

interface CollectionData {
  name: string;
  description?: string;
}

interface PersonData {
  display_name?: string;
  name?: string;
}

type DocumentRecord = HomesteadRecord<DocumentData>;
type CollectionRecord = HomesteadRecord<CollectionData>;
type PersonRecord = HomesteadRecord<PersonData>;

const DOC_TYPES = [
  { id: "unknown", label: "Unclassified" },
  { id: "medical-receipt", label: "Medical Receipt" },
  { id: "charitable-donation-receipt", label: "Charitable Donation Receipt" },
  { id: "tax-form", label: "Tax Form" },
  { id: "insurance", label: "Insurance" },
  { id: "medical-bill", label: "Medical Bill" },
  { id: "lab-result", label: "Lab Result" },
  { id: "prescription", label: "Prescription" },
  { id: "warranty", label: "Warranty" },
  { id: "property-tax", label: "Property Tax" },
  { id: "other", label: "Other" },
] as const;

const DOC_TYPE_LABEL = new Map<string, string>(DOC_TYPES.map((t) => [t.id, t.label]));
const MAX_FILE_BYTES = 20 * 1024 * 1024;
const ALL_VALUE = "__all__";
const NONE_VALUE = "__none__";

function parseTags(text: string): string[] {
  return String(text || "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
}

function formatMoney(val: unknown): string {
  if (typeof val !== "number" || !Number.isFinite(val)) return "";
  return `$${val.toFixed(2)}`;
}

function formatShortDate(iso?: string | null): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toISOString().slice(0, 10);
}

function linkedReceiptLabel(doc?: DocumentRecord | null): string | null {
  const ext = doc?.ext?.receipts;
  if (!ext || !ext.linked_resource) return null;
  if (typeof ext.label === "string" && ext.label.trim()) return ext.label.trim();
  if (String(ext.linked_resource).startsWith("hsa_receipts/")) {
    return "Saved as an HSA receipt";
  }
  if (String(ext.linked_resource).startsWith("charitable_receipts/")) {
    return "Saved as a charitable receipt";
  }
  return `Linked: ${ext.linked_resource}`;
}

export function App() {
  const [hs, setHs] = useState<HomesteadClient | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  const [docsMap, setDocsMap] = useState<Map<string, DocumentRecord>>(() => new Map());
  const [collectionsMap, setCollectionsMap] = useState<Map<string, CollectionRecord>>(
    () => new Map(),
  );
  const [peopleMap, setPeopleMap] = useState<Map<string, PersonRecord>>(() => new Map());

  // Collections panel
  const [collectionsOpen, setCollectionsOpen] = useState(false);
  const [newCollectionName, setNewCollectionName] = useState("");
  const [addingCollection, setAddingCollection] = useState(false);
  const [deletingColPath, setDeletingColPath] = useState<string | null>(null);
  const newCollectionInputRef = useRef<HTMLInputElement>(null);

  // Filters
  const [searchQuery, setSearchQuery] = useState("");
  const [typeFilter, setTypeFilter] = useState(ALL_VALUE);
  const [collectionFilter, setCollectionFilter] = useState(ALL_VALUE);
  const [personFilter, setPersonFilter] = useState(ALL_VALUE);

  // Upload dialog
  const [uploadOpen, setUploadOpen] = useState(false);
  const [uploadFile, setUploadFile] = useState<File | null>(null);
  const [uploadTitle, setUploadTitle] = useState("");
  const [uploadType, setUploadType] = useState("unknown");
  const [uploadCollection, setUploadCollection] = useState(NONE_VALUE);
  const [uploadTags, setUploadTags] = useState("");
  const [uploadStatus, setUploadStatus] = useState("");
  const [uploading, setUploading] = useState(false);
  const uploadFileInputRef = useRef<HTMLInputElement>(null);

  // Detail dialog
  const [activeDetailPath, setActiveDetailPath] = useState<string | null>(null);
  const [previewUrl, setPreviewUrl] = useState<string | null>(null);
  const [detailTitle, setDetailTitle] = useState("");
  const [detailType, setDetailType] = useState("unknown");
  const [detailMerchant, setDetailMerchant] = useState("");
  const [detailDate, setDetailDate] = useState("");
  const [detailAmount, setDetailAmount] = useState("");
  const [detailTaxYear, setDetailTaxYear] = useState("");
  const [detailCategory, setDetailCategory] = useState("");
  const [detailPerson, setDetailPerson] = useState(NONE_VALUE);
  const [detailTags, setDetailTags] = useState("");
  const [detailNotes, setDetailNotes] = useState("");
  const [detailStatus, setDetailStatus] = useState("");
  const [detailSaving, setDetailSaving] = useState(false);
  const [detailClassifying, setDetailClassifying] = useState(false);
  const [detailDeleting, setDetailDeleting] = useState(false);

  const activeDetailPathRef = useRef<string | null>(null);
  activeDetailPathRef.current = activeDetailPath;

  const activeDoc = activeDetailPath ? docsMap.get(activeDetailPath) || null : null;

  const sortedCollections = useMemo(
    () =>
      [...collectionsMap.values()].sort((a, b) =>
        String(a.name || "").localeCompare(String(b.name || "")),
      ),
    [collectionsMap],
  );

  const sortedPeople = useMemo(
    () =>
      [...peopleMap.values()].sort((a, b) =>
        String(a.display_name || a.name || "").localeCompare(
          String(b.display_name || b.name || ""),
        ),
      ),
    [peopleMap],
  );

  const personDisplayName = useCallback(
    (path: string) => {
      const p = peopleMap.get(path);
      return p?.display_name || p?.name || path;
    },
    [peopleMap],
  );

  // Reset invalid filter selections if a collection/person is deleted
  useEffect(() => {
    if (collectionFilter !== ALL_VALUE && !collectionsMap.has(collectionFilter)) {
      setCollectionFilter(ALL_VALUE);
    }
  }, [collectionFilter, collectionsMap]);

  useEffect(() => {
    if (personFilter !== ALL_VALUE && !peopleMap.has(personFilter)) {
      setPersonFilter(ALL_VALUE);
    }
  }, [personFilter, peopleMap]);

  // Initial load + live watch
  useEffect(() => {
    let cancelled = false;
    let stopDocs: (() => void) | null = null;
    let stopCols: (() => void) | null = null;

    const cleanup = () => {
      if (stopDocs) stopDocs();
      if (stopCols) stopCols();
    };
    const onPageHide = () => cleanup();
    window.addEventListener("pagehide", onPageHide);

    (async () => {
      try {
        const client = await connectHomestead();
        if (cancelled) return;
        setHs(client);
        client.info?.().then((info) => applyTheme(info)).catch(() => {});

        const [docs, cols, people] = await Promise.all([
          client.records.listAll<DocumentData>("documents", { order_by: "-create_time" }),
          client.records.listAll<CollectionData>("document_collections", { order_by: "create_time" }),
          client.records.listAll<PersonData>("people"),
        ]);
        if (cancelled) return;

        const nextDocs = new Map<string, DocumentRecord>();
        for (const d of docs) nextDocs.set(d.path, d);
        setDocsMap(nextDocs);

        const nextCols = new Map<string, CollectionRecord>();
        for (const c of cols) nextCols.set(c.path, c);
        setCollectionsMap(nextCols);

        const nextPeople = new Map<string, PersonRecord>();
        for (const p of people) nextPeople.set(p.path, p);
        setPeopleMap(nextPeople);

        setLoading(false);

        stopDocs = client.records.watch<DocumentData>("documents", (change) => {
          if (change.op === "remove") {
            setDocsMap((cur) => {
              if (!cur.has(change.path)) return cur;
              const next = new Map(cur);
              next.delete(change.path);
              return next;
            });
            if (activeDetailPathRef.current === change.path) {
              setActiveDetailPath(null);
            }
          } else if (change.record) {
            const rec = change.record;
            setDocsMap((cur) => {
              const next = new Map(cur);
              next.set(change.path, rec);
              return next;
            });
          }
        });

        stopCols = client.records.watch<CollectionData>("document_collections", (change) => {
          if (change.op === "remove") {
            setCollectionsMap((cur) => {
              if (!cur.has(change.path)) return cur;
              const next = new Map(cur);
              next.delete(change.path);
              return next;
            });
          } else if (change.record) {
            const rec = change.record;
            setCollectionsMap((cur) => {
              const next = new Map(cur);
              next.set(change.path, rec);
              return next;
            });
          }
        });
      } catch (err: any) {
        if (!cancelled) {
          setError(err?.message || "Could not connect to Homestead.");
          setLoading(false);
        }
      }
    })();

    return () => {
      cancelled = true;
      window.removeEventListener("pagehide", onPageHide);
      cleanup();
    };
  }, []);

  // Load image preview when detail dialog opens
  useEffect(() => {
    let cancelled = false;
    let objectUrl: string | null = null;

    setPreviewUrl((prev) => {
      if (prev) URL.revokeObjectURL(prev);
      return null;
    });

    if (
      hs &&
      activeDoc?.file &&
      typeof activeDoc.mime_type === "string" &&
      activeDoc.mime_type.startsWith("image/")
    ) {
      hs.blobs
        .download(activeDoc.file)
        .then((blob) => {
          if (cancelled) return;
          objectUrl = URL.createObjectURL(blob);
          setPreviewUrl(objectUrl);
        })
        .catch(() => {
          // Ignore preview download errors; Download button remains available.
        });
    }

    return () => {
      cancelled = true;
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [hs, activeDoc?.path, activeDoc?.file, activeDoc?.mime_type]);

  const populateDetailFields = useCallback((doc: DocumentRecord) => {
    setDetailTitle(doc.title || "");
    setDetailType(doc.doc_type || "unknown");
    setDetailMerchant(doc.merchant_or_org || "");
    setDetailDate(formatShortDate(doc.document_date));
    setDetailAmount(typeof doc.amount === "number" ? String(doc.amount) : "");
    setDetailTaxYear(typeof doc.tax_year === "number" ? String(doc.tax_year) : "");
    setDetailCategory(doc.category || "");
    setDetailPerson(Array.isArray(doc.people) && doc.people[0] ? doc.people[0] : NONE_VALUE);
    setDetailTags(Array.isArray(doc.tags) ? doc.tags.join(", ") : "");
    setDetailNotes(doc.notes || doc.summary || "");
    setDetailStatus("");
  }, []);

  const openDetail = useCallback(
    (doc: DocumentRecord) => {
      setActiveDetailPath(doc.path);
      populateDetailFields(doc);
    },
    [populateDetailFields],
  );

  const closeDetail = useCallback(() => {
    setActiveDetailPath(null);
    setDetailStatus("");
  }, []);

  const filteredDocs = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return [...docsMap.values()]
      .filter((doc) => {
        if (typeFilter !== ALL_VALUE && (doc.doc_type || "unknown") !== typeFilter) {
          return false;
        }
        if (
          collectionFilter !== ALL_VALUE &&
          !(Array.isArray(doc.collections) && doc.collections.includes(collectionFilter))
        ) {
          return false;
        }
        if (
          personFilter !== ALL_VALUE &&
          !(Array.isArray(doc.people) && doc.people.includes(personFilter))
        ) {
          return false;
        }
        if (q) {
          const hay = [
            doc.title,
            doc.merchant_or_org,
            doc.summary,
            doc.notes,
            doc.file_name,
            ...(Array.isArray(doc.tags) ? doc.tags : []),
          ]
            .filter(Boolean)
            .join(" ")
            .toLowerCase();
          if (!hay.includes(q)) return false;
        }
        return true;
      })
      .sort((a, b) => String(b.create_time || "").localeCompare(String(a.create_time || "")));
  }, [docsMap, searchQuery, typeFilter, collectionFilter, personFilter]);

  // Collection handlers
  const handleAddCollection = async (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!hs || addingCollection) return;
    const name = newCollectionName.trim();
    if (!name) return;
    setAddingCollection(true);
    setError("");
    try {
      const created = await hs.records.create<CollectionData>("document_collections", { name });
      setCollectionsMap((cur) => {
        const next = new Map(cur);
        next.set(created.path, created);
        return next;
      });
      setNewCollectionName("");
      toast.success(`Added collection ${name}`);
    } catch (err: any) {
      setError(err?.message || "Could not create collection.");
    } finally {
      setAddingCollection(false);
    }
  };

  const handleDeleteCollection = async (col: CollectionRecord) => {
    if (!hs) return;
    setDeletingColPath(col.path);
    setError("");
    try {
      await hs.records.delete(col.path);
      setCollectionsMap((cur) => {
        const next = new Map(cur);
        next.delete(col.path);
        return next;
      });
      toast(`Deleted collection ${col.name}`);
    } catch (err: any) {
      setError(err?.message || "Could not delete collection.");
    } finally {
      setDeletingColPath(null);
    }
  };

  // Upload handlers
  const resetUploadForm = () => {
    setUploadFile(null);
    setUploadTitle("");
    setUploadType("unknown");
    setUploadCollection(NONE_VALUE);
    setUploadTags("");
    setUploadStatus("");
    setUploading(false);
    if (uploadFileInputRef.current) uploadFileInputRef.current.value = "";
  };

  const handleUploadSubmit = async (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!hs || !uploadFile || uploading) return;
    if (uploadFile.size > MAX_FILE_BYTES) {
      setUploadStatus("File is too large (maximum 20 MB).");
      return;
    }

    setUploading(true);
    setUploadStatus("Uploading file…");
    try {
      const blob = await hs.blobs.upload(uploadFile);
      const manualTitle = uploadTitle.trim();
      const chosenType = uploadType || "unknown";
      const body: Record<string, any> = {
        title: manualTitle || uploadFile.name,
        title_edited: Boolean(manualTitle),
        file: blob.path,
        mime_type: uploadFile.type || "application/octet-stream",
        file_name: uploadFile.name,
        doc_type: chosenType,
        parse_status: chosenType === "unknown" ? "pending" : "parsed",
      };
      if (uploadCollection && uploadCollection !== NONE_VALUE) {
        body.collections = [uploadCollection];
      }
      const tags = parseTags(uploadTags);
      if (tags.length > 0) body.tags = tags;

      const created = await hs.records.create<DocumentData>("documents", body);
      setDocsMap((cur) => {
        const next = new Map(cur);
        next.set(created.path, created);
        return next;
      });
      resetUploadForm();
      setUploadOpen(false);
      toast.success(`Uploaded ${created.title}`);
    } catch (err: any) {
      setUploadStatus(err?.message || "Could not upload document.");
      setUploading(false);
    }
  };

  // Detail handlers
  const handleDownload = async () => {
    if (!hs || !activeDoc?.file) return;
    try {
      const blob = await hs.blobs.download(activeDoc.file);
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = activeDoc.file_name || activeDoc.title || "document";
      document.body.append(a);
      a.click();
      a.remove();
      window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (err: any) {
      setDetailStatus(err?.message || "Could not download file.");
    }
  };

  const handleClassify = async () => {
    if (!hs || !activeDoc || detailClassifying) return;
    setDetailClassifying(true);
    setDetailStatus("Classifying with AI…");
    try {
      const forced = detailType && detailType !== "unknown" ? detailType : undefined;
      const res = await hs.handlers.run("classify", { path: activeDoc.path, doc_type: forced });
      if (res?.result?.skipped === "ai_unavailable") {
        setDetailStatus("Vision AI is not enabled in Homestead Settings.");
      } else {
        const fresh = await hs.records.get<DocumentData>(activeDoc.path);
        setDocsMap((cur) => {
          const next = new Map(cur);
          next.set(fresh.path, fresh);
          return next;
        });
        populateDetailFields(fresh);
        toast.success("Document classified");
      }
    } catch (err: any) {
      setDetailStatus(err?.message || "Could not classify document.");
    } finally {
      setDetailClassifying(false);
    }
  };

  const handleDetailSave = async (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!hs || !activeDoc || detailSaving) return;
    setDetailSaving(true);
    setDetailStatus("Saving…");
    try {
      const nextTitle = detailTitle.trim() || activeDoc.title;
      const patch: Record<string, any> = {
        title: nextTitle,
        title_edited: Boolean(activeDoc.title_edited || nextTitle !== activeDoc.title),
        doc_type: detailType || "unknown",
        merchant_or_org: detailMerchant.trim() || null,
        document_date: detailDate ? `${detailDate}T12:00:00Z` : null,
        amount: detailAmount ? Number(detailAmount) : null,
        tax_year: detailTaxYear ? Number(detailTaxYear) : null,
        category: detailCategory.trim() || null,
        people: detailPerson && detailPerson !== NONE_VALUE ? [detailPerson] : [],
        tags: parseTags(detailTags),
        notes: detailNotes.trim() || null,
      };
      if (patch.doc_type !== "unknown" && activeDoc.parse_status === "pending") {
        patch.parse_status = "parsed";
      }
      const updated = await hs.records.update<DocumentData>(activeDoc.path, patch);
      setDocsMap((cur) => {
        const next = new Map(cur);
        next.set(updated.path, updated);
        return next;
      });
      closeDetail();
      toast.success("Saved document");
    } catch (err: any) {
      setDetailStatus(err?.message || "Could not save changes.");
    } finally {
      setDetailSaving(false);
    }
  };

  const handleDetailDelete = async () => {
    if (!hs || !activeDoc || detailDeleting) return;
    setDetailDeleting(true);
    try {
      await hs.records.delete(activeDoc.path);
      setDocsMap((cur) => {
        const next = new Map(cur);
        next.delete(activeDoc.path);
        return next;
      });
      const deletedTitle = activeDoc.title;
      closeDetail();
      toast(`Deleted ${deletedTitle}`);
    } catch (err: any) {
      setDetailStatus(err?.message || "Could not delete document.");
    } finally {
      setDetailDeleting(false);
    }
  };

  const activeLinkedLabel = linkedReceiptLabel(activeDoc);

  return (
    <div className="min-h-screen bg-background text-foreground">
      <main className="mx-auto max-w-4xl space-y-5 px-4 py-6 sm:px-6 sm:py-8">
        {/* Header */}
        <header className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <h1 className="text-2xl font-semibold tracking-tight text-foreground">Documents</h1>
            <Badge variant="secondary" className="tabular-nums">
              {filteredDocs.length}
            </Badge>
          </div>
          <div className="flex items-center gap-2">
            <Button
              type="button"
              variant={collectionsOpen ? "secondary" : "outline"}
              size="sm"
              onClick={() => {
                setCollectionsOpen((open) => {
                  const next = !open;
                  if (next) window.setTimeout(() => newCollectionInputRef.current?.focus(), 50);
                  return next;
                });
              }}
            >
              <FolderOpen className="size-4" />
              Collections
            </Button>
            <Button
              type="button"
              size="sm"
              disabled={!hs}
              onClick={() => {
                resetUploadForm();
                setUploadOpen(true);
              }}
            >
              <Upload className="size-4" />
              Upload
            </Button>
          </div>
        </header>

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        {/* Collections Panel */}
        {collectionsOpen && (
          <Card>
            <CardHeader className="flex flex-row items-center justify-between space-y-0 pb-3">
              <CardTitle className="text-base">Collections</CardTitle>
              <Button variant="outline" size="sm" onClick={() => setCollectionsOpen(false)}>
                Done
              </Button>
            </CardHeader>
            <CardContent className="space-y-4">
              <form
                onSubmit={handleAddCollection}
                className="flex flex-col gap-3 sm:flex-row sm:items-end"
              >
                <div className="flex-1 space-y-1.5">
                  <Label htmlFor="new-collection-name">New collection</Label>
                  <Input
                    ref={newCollectionInputRef}
                    id="new-collection-name"
                    value={newCollectionName}
                    onChange={(e) => setNewCollectionName(e.target.value)}
                    placeholder="e.g. 2026 Taxes, Medical, Home…"
                    autoComplete="off"
                    required
                  />
                </div>
                <Button type="submit" disabled={addingCollection || !newCollectionName.trim()}>
                  <Plus className="size-4" />
                  Add
                </Button>
              </form>

              {sortedCollections.length === 0 ? (
                <p className="text-sm text-muted-foreground">
                  No collections yet. Create one to organize documents.
                </p>
              ) : (
                <ul className="divide-y divide-border overflow-hidden rounded-lg border border-border">
                  {sortedCollections.map((col) => (
                    <li
                      key={col.path}
                      className="flex items-center justify-between gap-2 bg-card px-3.5 py-2.5"
                    >
                      <span className="flex items-center gap-2 text-sm font-medium text-foreground">
                        <FolderOpen className="size-4 text-muted-foreground" />
                        {col.name}
                      </span>
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        disabled={deletingColPath === col.path}
                        onClick={() => handleDeleteCollection(col)}
                        className="h-8 text-destructive hover:bg-danger-soft hover:text-destructive"
                      >
                        Delete
                      </Button>
                    </li>
                  ))}
                </ul>
              )}
            </CardContent>
          </Card>
        )}

        {/* Filter Bar */}
        <Card>
          <CardContent className="pt-5">
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-5">
              <div className="space-y-1.5 sm:col-span-2">
                <Label htmlFor="docs-search">Search</Label>
                <div className="relative">
                  <Search className="pointer-events-none absolute left-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
                  <Input
                    id="docs-search"
                    type="search"
                    value={searchQuery}
                    onChange={(e) => setSearchQuery(e.target.value)}
                    placeholder="Title, merchant, tag, summary…"
                    className="pl-8"
                  />
                </div>
              </div>

              <div className="space-y-1.5">
                <Label htmlFor="docs-type-filter">Type</Label>
                <Select value={typeFilter} onValueChange={setTypeFilter}>
                  <SelectTrigger id="docs-type-filter" className="w-full">
                    <SelectValue placeholder="All types" />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={ALL_VALUE}>All types</SelectItem>
                    {DOC_TYPES.map((t) => (
                      <SelectItem key={t.id} value={t.id}>
                        {t.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>

              <div className="space-y-1.5">
                <Label htmlFor="docs-collection-filter">Collection</Label>
                <Select value={collectionFilter} onValueChange={setCollectionFilter}>
                  <SelectTrigger id="docs-collection-filter" className="w-full">
                    <SelectValue placeholder="All collections" />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={ALL_VALUE}>All collections</SelectItem>
                    {sortedCollections.map((c) => (
                      <SelectItem key={c.path} value={c.path}>
                        {c.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>

              <div className="space-y-1.5">
                <Label htmlFor="docs-person-filter">Person</Label>
                <Select value={personFilter} onValueChange={setPersonFilter}>
                  <SelectTrigger id="docs-person-filter" className="w-full">
                    <SelectValue placeholder="Everyone" />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={ALL_VALUE}>Everyone</SelectItem>
                    {sortedPeople.map((p) => (
                      <SelectItem key={p.path} value={p.path}>
                        {p.display_name || p.name || p.path}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </div>
          </CardContent>
        </Card>

        {/* Document List */}
        {loading ? (
          <Card>
            <CardContent className="space-y-3 py-6">
              <Skeleton className="h-14 w-full" />
              <Skeleton className="h-14 w-full" />
              <Skeleton className="h-14 w-full" />
            </CardContent>
          </Card>
        ) : filteredDocs.length === 0 ? (
          <EmptyState
            icon={<FileText className="size-6 text-muted-foreground" />}
            title={
              docsMap.size === 0
                ? "No documents yet"
                : "No documents match the current filters"
            }
            detail={
              docsMap.size === 0
                ? "Upload a PDF or photo to store, organize, and classify it with AI."
                : "Try clearing or adjusting your search query and filters."
            }
            action={
              docsMap.size === 0 ? (
                <Button
                  onClick={() => {
                    resetUploadForm();
                    setUploadOpen(true);
                  }}
                >
                  <Upload className="size-4" />
                  Upload first document
                </Button>
              ) : (
                <Button
                  variant="outline"
                  onClick={() => {
                    setSearchQuery("");
                    setTypeFilter(ALL_VALUE);
                    setCollectionFilter(ALL_VALUE);
                    setPersonFilter(ALL_VALUE);
                  }}
                >
                  Clear filters
                </Button>
              )
            }
          />
        ) : (
          <Card className="overflow-hidden py-0">
            <ul className="divide-y divide-border">
              {filteredDocs.map((doc) => {
                const isPending = doc.parse_status === "pending";
                const linkedLabel = linkedReceiptLabel(doc);
                const dateStr = formatShortDate(doc.document_date || doc.create_time);
                const isImage = typeof doc.mime_type === "string" && doc.mime_type.startsWith("image/");

                return (
                  <li
                    key={doc.path}
                    tabIndex={0}
                    role="button"
                    onClick={() => openDetail(doc)}
                    onKeyDown={(ev) => {
                      if (ev.key === "Enter" || ev.key === " ") {
                        ev.preventDefault();
                        openDetail(doc);
                      }
                    }}
                    className="flex cursor-pointer items-start gap-3.5 px-4 py-3.5 transition-colors hover:bg-muted/45 focus-visible:bg-muted/45 focus-visible:outline-none"
                  >
                    <div className="mt-0.5 flex size-9 shrink-0 items-center justify-center rounded-lg bg-muted text-muted-foreground">
                      {isImage ? (
                        <ImageIcon className="size-4" />
                      ) : (
                        <FileText className="size-4" />
                      )}
                    </div>
                    <div className="min-w-0 flex-1 space-y-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="break-words font-semibold text-foreground">
                          {doc.title || doc.file_name || "Untitled document"}
                        </span>
                        <Badge
                          variant="secondary"
                          className={cn(
                            "text-[11px] font-medium",
                            isPending && "bg-warn-soft text-warn-ink",
                          )}
                        >
                          {DOC_TYPE_LABEL.get(doc.doc_type || "unknown") ||
                            doc.doc_type ||
                            "Unclassified"}
                        </Badge>
                        {linkedLabel && (
                          <Badge
                            variant="secondary"
                            className="gap-1 bg-ok-soft text-[11px] font-medium text-ok-ink"
                          >
                            <CheckCircle2 className="size-3" />
                            {linkedLabel}
                          </Badge>
                        )}
                      </div>
                      <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-xs text-muted-foreground">
                        {doc.merchant_or_org && <span>{doc.merchant_or_org}</span>}
                        {dateStr && <span className="tabular-nums">{dateStr}</span>}
                        {typeof doc.amount === "number" && Number.isFinite(doc.amount) && (
                          <span className="font-medium tabular-nums text-foreground">
                            {formatMoney(doc.amount)}
                          </span>
                        )}
                        {Array.isArray(doc.people) && doc.people.length > 0 && (
                          <span>{doc.people.map(personDisplayName).join(", ")}</span>
                        )}
                        {Array.isArray(doc.tags) && doc.tags.length > 0 && (
                          <span className="text-primary">
                            {doc.tags.map((t) => `#${t}`).join(" ")}
                          </span>
                        )}
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          </Card>
        )}
      </main>

      {/* Upload Document Dialog */}
      <Dialog
        open={uploadOpen}
        onOpenChange={(open) => {
          if (!open) resetUploadForm();
          setUploadOpen(open);
        }}
      >
        <DialogContent className="sm:max-w-lg">
          <form onSubmit={handleUploadSubmit} className="space-y-4">
            <DialogHeader>
              <DialogTitle>Upload Document</DialogTitle>
              <DialogDescription>
                Upload a PDF or image. AI can automatically classify it and extract key fields.
              </DialogDescription>
            </DialogHeader>

            <div className="space-y-3.5">
              <div className="space-y-1.5">
                <Label htmlFor="upload-doc-file">File (PDF or image, max 20 MB)</Label>
                <Input
                  ref={uploadFileInputRef}
                  id="upload-doc-file"
                  type="file"
                  accept="application/pdf,image/*"
                  required
                  onChange={(e) => {
                    const file = e.target.files?.[0] || null;
                    setUploadFile(file);
                    setUploadStatus("");
                  }}
                />
              </div>

              <div className="space-y-1.5">
                <Label htmlFor="upload-doc-title">Title (optional — AI can infer this)</Label>
                <Input
                  id="upload-doc-title"
                  value={uploadTitle}
                  onChange={(e) => setUploadTitle(e.target.value)}
                  placeholder="Defaults to filename"
                  autoComplete="off"
                />
              </div>

              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div className="space-y-1.5">
                  <Label htmlFor="upload-doc-type">Document type</Label>
                  <Select value={uploadType} onValueChange={setUploadType}>
                    <SelectTrigger id="upload-doc-type" className="w-full">
                      <SelectValue placeholder="Auto-detect with AI" />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="unknown">Auto-detect with AI</SelectItem>
                      {DOC_TYPES.filter((t) => t.id !== "unknown").map((t) => (
                        <SelectItem key={t.id} value={t.id}>
                          {t.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>

                <div className="space-y-1.5">
                  <Label htmlFor="upload-doc-collection">Collection</Label>
                  <Select value={uploadCollection} onValueChange={setUploadCollection}>
                    <SelectTrigger id="upload-doc-collection" className="w-full">
                      <SelectValue placeholder="None" />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={NONE_VALUE}>None</SelectItem>
                      {sortedCollections.map((c) => (
                        <SelectItem key={c.path} value={c.path}>
                          {c.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
              </div>

              <div className="space-y-1.5">
                <Label htmlFor="upload-doc-tags">Tags (comma-separated)</Label>
                <Input
                  id="upload-doc-tags"
                  value={uploadTags}
                  onChange={(e) => setUploadTags(e.target.value)}
                  placeholder="e.g. 2026, taxes, clinic"
                  autoComplete="off"
                />
              </div>

              {uploadStatus && (
                <p className="text-sm text-muted-foreground" role="status">
                  {uploadStatus}
                </p>
              )}
            </div>

            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                disabled={uploading}
                onClick={() => {
                  resetUploadForm();
                  setUploadOpen(false);
                }}
              >
                Cancel
              </Button>
              <Button type="submit" disabled={uploading || !uploadFile}>
                <Upload className="size-4" />
                {uploading ? "Uploading…" : "Upload"}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Document Detail Dialog */}
      <Dialog
        open={Boolean(activeDoc)}
        onOpenChange={(open) => {
          if (!open) closeDetail();
        }}
      >
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-xl">
          {activeDoc && (
            <form onSubmit={handleDetailSave} className="space-y-4">
              <DialogHeader>
                <DialogTitle className="pr-6">{activeDoc.title || "Document"}</DialogTitle>
                <DialogDescription>
                  {activeDoc.file_name || "Inspect metadata, download the original file, or re-run AI classification."}
                </DialogDescription>
              </DialogHeader>

              {activeLinkedLabel && (
                <div className="flex items-center gap-2 rounded-lg bg-ok-soft px-3 py-2 text-sm font-medium text-ok-ink">
                  <CheckCircle2 className="size-4 shrink-0" />
                  <span>{activeLinkedLabel}</span>
                </div>
              )}

              {previewUrl && (
                <div className="overflow-hidden rounded-lg border border-border bg-muted/40 p-2 text-center">
                  <img
                    src={previewUrl}
                    alt="Document preview"
                    className="mx-auto max-h-56 w-auto rounded object-contain"
                  />
                </div>
              )}

              <div className="flex flex-wrap items-center gap-2">
                <Button type="button" variant="outline" size="sm" onClick={handleDownload}>
                  <Download className="size-4" />
                  Download file
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={detailClassifying}
                  onClick={handleClassify}
                >
                  <Sparkles className={cn("size-4", detailClassifying && "animate-pulse")} />
                  {detailClassifying ? "Classifying…" : "Classify with AI"}
                </Button>
                <Badge
                  variant="secondary"
                  className={cn(
                    "ml-auto capitalize",
                    activeDoc.parse_status === "pending" && "bg-warn-soft text-warn-ink",
                    activeDoc.parse_status === "parsed" && "bg-ok-soft text-ok-ink",
                  )}
                >
                  {activeDoc.parse_status || "pending"}
                </Badge>
              </div>

              <div className="space-y-3">
                <div className="space-y-1.5">
                  <Label htmlFor="detail-title">Title</Label>
                  <Input
                    id="detail-title"
                    value={detailTitle}
                    onChange={(e) => setDetailTitle(e.target.value)}
                    required
                  />
                </div>

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div className="space-y-1.5">
                    <Label htmlFor="detail-type">Document type</Label>
                    <Select value={detailType} onValueChange={setDetailType}>
                      <SelectTrigger id="detail-type" className="w-full">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {DOC_TYPES.map((t) => (
                          <SelectItem key={t.id} value={t.id}>
                            {t.label}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="detail-merchant">Merchant / Organization</Label>
                    <Input
                      id="detail-merchant"
                      value={detailMerchant}
                      onChange={(e) => setDetailMerchant(e.target.value)}
                      placeholder="e.g. CVS Pharmacy, Red Cross"
                    />
                  </div>
                </div>

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                  <div className="space-y-1.5">
                    <Label htmlFor="detail-date">Date</Label>
                    <Input
                      id="detail-date"
                      type="date"
                      value={detailDate}
                      onChange={(e) => setDetailDate(e.target.value)}
                    />
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="detail-amount">Amount ($)</Label>
                    <Input
                      id="detail-amount"
                      type="number"
                      step="0.01"
                      min="0"
                      value={detailAmount}
                      onChange={(e) => setDetailAmount(e.target.value)}
                      placeholder="0.00"
                    />
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="detail-tax-year">Tax year</Label>
                    <Input
                      id="detail-tax-year"
                      type="number"
                      min="1900"
                      max="2999"
                      value={detailTaxYear}
                      onChange={(e) => setDetailTaxYear(e.target.value)}
                      placeholder="2026"
                    />
                  </div>
                </div>

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div className="space-y-1.5">
                    <Label htmlFor="detail-category">Category / Subtype</Label>
                    <Input
                      id="detail-category"
                      value={detailCategory}
                      onChange={(e) => setDetailCategory(e.target.value)}
                      placeholder="e.g. Medical, Dental, Rx"
                    />
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="detail-person">Person</Label>
                    <Select value={detailPerson} onValueChange={setDetailPerson}>
                      <SelectTrigger id="detail-person" className="w-full">
                        <SelectValue placeholder="None" />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value={NONE_VALUE}>None</SelectItem>
                        {sortedPeople.map((p) => (
                          <SelectItem key={p.path} value={p.path}>
                            {p.display_name || p.name || p.path}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                </div>

                <div className="space-y-1.5">
                  <Label htmlFor="detail-tags">Tags (comma-separated)</Label>
                  <Input
                    id="detail-tags"
                    value={detailTags}
                    onChange={(e) => setDetailTags(e.target.value)}
                    placeholder="e.g. hsa, 2026"
                  />
                </div>

                <div className="space-y-1.5">
                  <Label htmlFor="detail-notes">Summary / Notes</Label>
                  <Textarea
                    id="detail-notes"
                    rows={2}
                    value={detailNotes}
                    onChange={(e) => setDetailNotes(e.target.value)}
                  />
                </div>

                {detailStatus && (
                  <p className="text-sm text-muted-foreground" role="status">
                    {detailStatus}
                  </p>
                )}
              </div>

              <DialogFooter className="flex-row items-center justify-between sm:justify-between">
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  disabled={detailDeleting || detailSaving}
                  onClick={handleDetailDelete}
                  className="text-destructive hover:bg-danger-soft hover:text-destructive"
                >
                  <Trash2 className="size-4" />
                  Delete
                </Button>
                <div className="flex items-center gap-2">
                  <Button type="button" variant="outline" size="sm" onClick={closeDetail}>
                    Cancel
                  </Button>
                  <Button type="submit" size="sm" disabled={detailSaving}>
                    {detailSaving ? "Saving…" : "Save changes"}
                  </Button>
                </div>
              </DialogFooter>
            </form>
          )}
        </DialogContent>
      </Dialog>

      <Toaster position="bottom-right" />
    </div>
  );
}

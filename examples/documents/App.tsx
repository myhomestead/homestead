import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Archive,
  Bell,
  Briefcase,
  Check,
  CheckCircle2,
  CreditCard,
  Download,
  FilePlus2,
  FileText,
  FolderOpen,
  Image as ImageIcon,
  Layers,
  Link2,
  MessageSquare,
  Pin,
  Plus,
  Scissors,
  Search,
  Share2,
  SlidersHorizontal,
  Sparkles,
  Trash2,
  Upload,
  Wand2,
} from "lucide-react";
import {
  Alert,
  AlertDescription,
  applyTheme,
  Badge,
  Button,
  Card,
  CardContent,
  CardHeader,
  CardTitle,
  Checkbox,
  cn,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  EmptyState,
  Input,
  Label,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Switch,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  Textarea,
  toast,
  Toaster,
} from "@homestead/ui";
import { connect as connectHomestead } from "@homestead/sdk";

type HomesteadClient = any;
type HomesteadRecord = any;

interface DocumentData {
  title: string;
  title_edited?: boolean;
  file: string;
  thumbnail?: string | null;
  mime_type?: string;
  file_name?: string;
  extracted_text?: string | null;
  doc_type?: string;
  custom_type?: string | null;
  parse_status?: "pending" | "parsed" | "unmatched" | "failed";
  review_status?: "needs_review" | "confirmed" | "auto_filed";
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
  action_date?: string | null;
  action_kind?: "none" | "due" | "renewal" | "expiration" | "follow_up";
  action_summary?: string | null;
  action_status?: "open" | "done" | "dismissed";
  pinned_wallet?: boolean;
  wallet_category?: "insurance" | "id" | "vehicle" | "medical" | "emergency" | "other";
  source_kind?: string | null;
  source_label?: string | null;
  source_sender?: string | null;
  source_url?: string | null;
  group_key?: string | null;
  tags?: string[];
  collections?: string[];
  people?: string[];
  notes?: string | null;
  ext?: {
    receipts?: {
      linked_resource?: string;
      label?: string;
    };
    documents?: {
      suggested_links?: Array<{
        path: string;
        title?: string;
        reason?: string;
      }>;
    };
    steward?: {
      alternate_files?: Array<{
        blob: string;
        file_name?: string;
        merged_from?: string;
      }>;
    };
  };
}

interface CollectionData {
  name: string;
  description?: string;
}

interface RuleData {
  name: string;
  enabled?: boolean;
  priority?: number;
  match_sender?: string;
  match_text?: string;
  assign_doc_type?: string;
  assign_custom_type?: string;
  assign_tags?: string[];
  assign_collection?: string;
  extraction_prompt?: string;
}

interface ExpectedDocData {
  label: string;
  year: number;
  doc_type?: string;
  merchant_or_org?: string;
  person?: string;
  expected_month?: number;
  status: "waiting" | "received" | "skipped";
  matched_document?: string;
  seeded_from?: string;
}

interface CaseData {
  title: string;
  status: "open" | "waiting" | "resolved";
  category?: string;
  person?: string;
  opened_date?: string;
  total_amount?: number;
  notes?: string;
}

interface PersonData {
  display_name?: string;
  name?: string;
}

type DocumentRecord = HomesteadRecord;
type CollectionRecord = HomesteadRecord;
type RuleRecord = HomesteadRecord;
type ExpectedDocRecord = HomesteadRecord;
type CaseRecord = HomesteadRecord;
type PersonRecord = HomesteadRecord;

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

const WALLET_CATEGORIES = [
  { id: "insurance", label: "Insurance" },
  { id: "id", label: "ID / Passport" },
  { id: "vehicle", label: "Vehicle" },
  { id: "medical", label: "Medical" },
  { id: "emergency", label: "Emergency" },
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

function slugify(input: string): string {
  return (
    String(input || "document")
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 48) || "document"
  );
}

function extFromDoc(doc: DocumentRecord): string {
  const fn = String(doc.file_name || "");
  const dot = fn.lastIndexOf(".");
  if (dot > 0 && dot < fn.length - 1) {
    const ext = fn.slice(dot + 1).toLowerCase().replace(/[^a-z0-9]/g, "");
    if (ext.length >= 2 && ext.length <= 6) return ext;
  }
  const mime = String(doc.mime_type || "");
  if (mime.includes("pdf")) return "pdf";
  if (mime.includes("png")) return "png";
  if (mime.includes("jpeg") || mime.includes("jpg")) return "jpg";
  if (mime.includes("html")) return "html";
  if (mime.includes("plain")) return "txt";
  return "bin";
}

function csvCell(v: unknown): string {
  const s = String(v ?? "");
  if (s.includes(",") || s.includes('"') || s.includes("\n")) {
    return `"${s.replace(/"/g, '""')}"`;
  }
  return s;
}

function buildSnippet(text?: string | null, query?: string): string {
  const clean = String(text || "").replace(/\s+/g, " ").trim();
  if (!clean) return "";
  const q = String(query || "").trim().toLowerCase();
  if (!q) return clean.slice(0, 160);
  const idx = clean.toLowerCase().indexOf(q);
  if (idx < 0) return clean.slice(0, 160);
  const start = Math.max(0, idx - 45);
  const end = Math.min(clean.length, idx + q.length + 95);
  return `${start > 0 ? "…" : ""}${clean.slice(start, end)}${end < clean.length ? "…" : ""}`;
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

function triggerBlobDownload(blob: Blob, filename: string) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.append(a);
  a.click();
  a.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function App() {
  const [hs, setHs] = useState<HomesteadClient | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  const [docsMap, setDocsMap] = useState<Map<string, DocumentRecord>>(() => new Map());
  const [collectionsMap, setCollectionsMap] = useState<Map<string, CollectionRecord>>(
    () => new Map(),
  );
  const [rulesMap, setRulesMap] = useState<Map<string, RuleRecord>>(() => new Map());
  const [expectedMap, setExpectedMap] = useState<Map<string, ExpectedDocRecord>>(() => new Map());
  const [casesMap, setCasesMap] = useState<Map<string, CaseRecord>>(() => new Map());
  const [peopleMap, setPeopleMap] = useState<Map<string, PersonRecord>>(() => new Map());

  // Server-side FTS5 / Hybrid search state
  const [searchQuery, setSearchQuery] = useState("");
  const [serverSearchPaths, setServerSearchPaths] = useState<string[] | null>(null);
  const [searchingServer, setSearchingServer] = useState(false);

  // Filters & multi-select
  const [typeFilter, setTypeFilter] = useState(ALL_VALUE);
  const [collectionFilter, setCollectionFilter] = useState(ALL_VALUE);
  const [personFilter, setPersonFilter] = useState(ALL_VALUE);
  const [needsReviewOnly, setNeedsReviewOnly] = useState(false);
  const [selectedPaths, setSelectedPaths] = useState<Set<string>>(() => new Set());

  // Collections panel
  const [collectionsOpen, setCollectionsOpen] = useState(false);
  const [newCollectionName, setNewCollectionName] = useState("");
  const [addingCollection, setAddingCollection] = useState(false);
  const [deletingColPath, setDeletingColPath] = useState<string | null>(null);
  const newCollectionInputRef = useRef<HTMLInputElement>(null);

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
  const [detailPinnedWallet, setDetailPinnedWallet] = useState(false);
  const [detailWalletCategory, setDetailWalletCategory] = useState("insurance");
  const [detailActionDate, setDetailActionDate] = useState("");
  const [detailActionKind, setDetailActionKind] = useState("none");
  const [detailActionSummary, setDetailActionSummary] = useState("");
  const [detailStatus, setDetailStatus] = useState("");
  const [detailSaving, setDetailSaving] = useState(false);
  const [detailClassifying, setDetailClassifying] = useState(false);
  const [detailDeleting, setDetailDeleting] = useState(false);
  const [splitRangesText, setSplitRangesText] = useState("");
  const [splittingPdf, setSplittingPdf] = useState(false);

  // Ask My Documents dialog
  const [askOpen, setAskOpen] = useState(false);
  const [askPrompt, setAskPrompt] = useState("");
  const [askAnswer, setAskAnswer] = useState("");
  const [askCitations, setAskCitations] = useState<DocumentRecord[]>([]);
  const [asking, setAsking] = useState(false);

  // Radar & Checklist dialog
  const [radarOpen, setRadarOpen] = useState(false);
  const [checklistYear, setChecklistYear] = useState(() => new Date().getFullYear());
  const [seedingYear, setSeedingYear] = useState(false);

  // Cases & Rules dialog
  const [casesRulesOpen, setCasesRulesOpen] = useState(false);
  const [newCaseTitle, setNewCaseTitle] = useState("");
  const [newCaseCategory, setNewCaseCategory] = useState("Medical");
  const [newRuleName, setNewRuleName] = useState("");
  const [newRuleSender, setNewRuleSender] = useState("");
  const [newRuleText, setNewRuleText] = useState("");
  const [newRuleType, setNewRuleType] = useState(NONE_VALUE);
  const [newRuleCustomType, setNewRuleCustomType] = useState("");
  const [newRuleTags, setNewRuleTags] = useState("");

  // Share Packet dialog
  const [packetOpen, setPacketOpen] = useState(false);
  const [packetTitle, setPacketTitle] = useState("Shared Document Packet");
  const [packetRecipient, setPacketRecipient] = useState("");
  const [packetExpireDays, setPacketExpireDays] = useState("30");
  const [packetUrl, setPacketUrl] = useState("");
  const [publishingPacket, setPublishingPacket] = useState(false);

  // Batch Merge / Export status
  const [mergingPdf, setMergingPdf] = useState(false);
  const [exportingZip, setExportingZip] = useState(false);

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

  const sortedRules = useMemo(
    () =>
      [...rulesMap.values()].sort(
        (a, b) => Number(a.priority ?? 100) - Number(b.priority ?? 100),
      ),
    [rulesMap],
  );

  const sortedCases = useMemo(
    () =>
      [...casesMap.values()].sort((a, b) =>
        String(b.create_time || "").localeCompare(String(a.create_time || "")),
      ),
    [casesMap],
  );

  const walletDocs = useMemo(
    () =>
      [...docsMap.values()]
        .filter((d) => Boolean(d.pinned_wallet))
        .sort((a, b) => String(a.title || "").localeCompare(String(b.title || ""))),
    [docsMap],
  );

  const needsReviewCount = useMemo(
    () => [...docsMap.values()].filter((d) => d.review_status === "needs_review").length,
    [docsMap],
  );

  const openActionDocs = useMemo(
    () =>
      [...docsMap.values()]
        .filter(
          (d) =>
            d.action_date &&
            d.action_kind &&
            d.action_kind !== "none" &&
            d.action_status !== "done" &&
            d.action_status !== "dismissed",
        )
        .sort((a, b) => String(a.action_date || "").localeCompare(String(b.action_date || ""))),
    [docsMap],
  );

  const yearExpectedDocs = useMemo(
    () =>
      [...expectedMap.values()]
        .filter((e) => Number(e.year) === Number(checklistYear))
        .sort((a, b) => Number(a.expected_month || 12) - Number(b.expected_month || 12)),
    [expectedMap, checklistYear],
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
    const stops: Array<() => void> = [];

    const cleanup = () => {
      for (const s of stops) s();
    };
    const onPageHide = () => cleanup();
    window.addEventListener("pagehide", onPageHide);

    const watchInto = (
      client: HomesteadClient,
      col: string,
      setter: React.Dispatch<React.SetStateAction<Map<string, HomesteadRecord>>>,
      onRemove?: (path: string) => void,
    ) => {
      try {
        const stop = client.records.watch(col, (change: any) => {
          if (change.op === "remove") {
            setter((cur) => {
              if (!cur.has(change.path)) return cur;
              const next = new Map(cur);
              next.delete(change.path);
              return next;
            });
            if (onRemove) onRemove(change.path);
          } else if (change.record) {
            setter((cur) => {
              const next = new Map(cur);
              next.set(change.path, change.record);
              return next;
            });
          }
        });
        stops.push(stop);
      } catch {
        // Ignore watch failure on optional collections
      }
    };

    (async () => {
      try {
        const client = await connectHomestead();
        if (cancelled) return;
        setHs(client);
        client.info?.().then((info: any) => applyTheme(info)).catch(() => {});

        const [docs, cols, people, rules, expected, cases] = await Promise.all([
          client.records.listAll("documents", { order_by: "-create_time" }),
          client.records.listAll("document_collections", { order_by: "create_time" }),
          client.records.listAll("people"),
          client.records.listAll("document_rules").catch(() => []),
          client.records.listAll("expected_documents").catch(() => []),
          client.records.listAll("document_cases").catch(() => []),
        ]);
        if (cancelled) return;

        setDocsMap(new Map(docs.map((d: any) => [d.path, d])));
        setCollectionsMap(new Map(cols.map((c: any) => [c.path, c])));
        setPeopleMap(new Map(people.map((p: any) => [p.path, p])));
        setRulesMap(new Map(rules.map((r: any) => [r.path, r])));
        setExpectedMap(new Map(expected.map((e: any) => [e.path, e])));
        setCasesMap(new Map(cases.map((c: any) => [c.path, c])));

        setLoading(false);

        watchInto(client, "documents", setDocsMap, (path) => {
          if (activeDetailPathRef.current === path) setActiveDetailPath(null);
        });
        watchInto(client, "document_collections", setCollectionsMap);
        watchInto(client, "document_rules", setRulesMap);
        watchInto(client, "expected_documents", setExpectedMap);
        watchInto(client, "document_cases", setCasesMap);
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

  // Debounced server-side FTS5 / Hybrid search
  useEffect(() => {
    const q = searchQuery.trim();
    if (!hs || !q) {
      setServerSearchPaths(null);
      setSearchingServer(false);
      return;
    }
    let cancelled = false;
    setSearchingServer(true);
    const timer = window.setTimeout(async () => {
      try {
        const res = await hs.records.list("documents", {
          search: q,
          search_mode: "auto",
          page_size: 100,
        });
        if (cancelled) return;
        const hits: DocumentRecord[] = Array.isArray(res?.results) ? res.results : [];
        setServerSearchPaths(hits.map((h) => h.path));
      } catch {
        if (!cancelled) setServerSearchPaths(null);
      } finally {
        if (!cancelled) setSearchingServer(false);
      }
    }, 180);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [hs, searchQuery]);

  // Load image or thumbnail preview when detail dialog opens
  useEffect(() => {
    let cancelled = false;
    let objectUrl: string | null = null;

    setPreviewUrl((prev) => {
      if (prev) URL.revokeObjectURL(prev);
      return null;
    });

    const previewBlob =
      activeDoc?.thumbnail ||
      (typeof activeDoc?.mime_type === "string" && activeDoc.mime_type.startsWith("image/")
        ? activeDoc.file
        : null);

    if (hs && previewBlob) {
      hs.blobs
        .download(previewBlob)
        .then((blob: Blob) => {
          if (cancelled) return;
          objectUrl = URL.createObjectURL(blob);
          setPreviewUrl(objectUrl);
        })
        .catch(() => {});
    }

    return () => {
      cancelled = true;
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [hs, activeDoc?.path, activeDoc?.file, activeDoc?.thumbnail, activeDoc?.mime_type]);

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
    setDetailPinnedWallet(Boolean(doc.pinned_wallet));
    setDetailWalletCategory(doc.wallet_category || "insurance");
    setDetailActionDate(formatShortDate(doc.action_date));
    setDetailActionKind(doc.action_kind || "none");
    setDetailActionSummary(doc.action_summary || "");
    setSplitRangesText("");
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
    const serverRank =
      serverSearchPaths !== null
        ? new Map<string, number>(serverSearchPaths.map((p, idx) => [p, idx]))
        : null;

    return [...docsMap.values()]
      .filter((doc) => {
        if (needsReviewOnly && doc.review_status !== "needs_review") {
          return false;
        }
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
          if (serverRank !== null && serverRank.has(doc.path)) {
            return true;
          }
          const hay = [
            doc.title,
            doc.merchant_or_org,
            doc.summary,
            doc.notes,
            doc.extracted_text,
            doc.file_name,
            doc.source_label,
            doc.source_sender,
            doc.custom_type,
            ...(Array.isArray(doc.tags) ? doc.tags : []),
          ]
            .filter(Boolean)
            .join(" ")
            .toLowerCase();
          if (!hay.includes(q)) return false;
        }
        return true;
      })
      .sort((a, b) => {
        if (serverRank !== null) {
          const ra = serverRank.has(a.path) ? serverRank.get(a.path)! : 99999;
          const rb = serverRank.has(b.path) ? serverRank.get(b.path)! : 99999;
          if (ra !== rb) return ra - rb;
        }
        return String(b.create_time || "").localeCompare(String(a.create_time || ""));
      });
  }, [
    docsMap,
    searchQuery,
    serverSearchPaths,
    typeFilter,
    collectionFilter,
    personFilter,
    needsReviewOnly,
  ]);

  const toggleSelectDoc = (path: string) => {
    setSelectedPaths((prev) => {
      const next = new Set(prev);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  };

  // Studio "Build an app from these docs" handoff link (Task 28)
  const studioBuildHref = useMemo(() => {
    const p = new URLSearchParams();
    p.set("mode", "build");
    p.set("from_collection", "documents");
    const labelParts: string[] = [];
    if (typeFilter !== ALL_VALUE) {
      labelParts.push(DOC_TYPE_LABEL.get(typeFilter) || typeFilter);
      p.set("filter", `doc_type = "${typeFilter}"`);
    }
    if (collectionFilter !== ALL_VALUE) {
      const colName = collectionsMap.get(collectionFilter)?.name || collectionFilter;
      labelParts.push(colName);
    }
    if (labelParts.length > 0) p.set("label", labelParts.join(" / "));
    p.set("count", String(filteredDocs.length));
    const base = hs?.hub ? hs.hub.replace(/\/$/, "") : "";
    return `${base}/#/studio?${p.toString()}`;
  }, [typeFilter, collectionFilter, collectionsMap, filteredDocs.length]);

  // Collection handlers
  const handleAddCollection = async (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!hs || addingCollection) return;
    const name = newCollectionName.trim();
    if (!name) return;
    setAddingCollection(true);
    setError("");
    try {
      const created = await hs.records.create("document_collections", { name });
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
        review_status: chosenType === "unknown" ? "needs_review" : "confirmed",
        source_kind: "manual",
      };
      if (uploadCollection && uploadCollection !== NONE_VALUE) {
        body.collections = [uploadCollection];
      }
      const tags = parseTags(uploadTags);
      if (tags.length > 0) body.tags = tags;

      const created = await hs.records.create("documents", body);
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

  // Quick Confirm & File (Task 25)
  const handleQuickConfirm = async (doc: DocumentRecord, ev?: React.MouseEvent) => {
    ev?.stopPropagation();
    if (!hs) return;
    try {
      const updated = await hs.records.update(doc.path, { review_status: "confirmed" });
      setDocsMap((cur) => {
        const next = new Map(cur);
        next.set(updated.path, updated);
        return next;
      });
      toast.success(`Confirmed ${doc.title}`);
    } catch (err: any) {
      toast.error(err?.message || "Could not confirm document.");
    }
  };

  // Detail handlers
  const handleDownload = async () => {
    if (!hs || !activeDoc?.file) return;
    try {
      const blob = await hs.blobs.download(activeDoc.file);
      triggerBlobDownload(blob, activeDoc.file_name || activeDoc.title || "document");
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
        const fresh = await hs.records.get(activeDoc.path);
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

  const handleSplitPdf = async () => {
    if (!hs || !activeDoc?.file || splittingPdf) return;
    const parts = splitRangesText
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    if (parts.length === 0) {
      setDetailStatus("Enter page ranges like 1-2, 3-5.");
      return;
    }
    const ranges = parts
      .map((part) => {
        const [a, b] = part.split("-").map((n) => parseInt(n.trim(), 10));
        if (!Number.isFinite(a) || a < 1) return null;
        return [a, Number.isFinite(b) && b >= a ? b : a];
      })
      .filter(Boolean);
    if (ranges.length === 0) {
      setDetailStatus("Enter valid 1-based page ranges (e.g. 1-2, 3-4).");
      return;
    }
    setSplittingPdf(true);
    setDetailStatus("Splitting PDF…");
    try {
      const res = await hs.blobs.splitPdf(activeDoc.file, ranges);
      const blobs = Array.isArray(res?.blobs) ? res.blobs : [];
      for (let i = 0; i < blobs.length; i++) {
        const b = blobs[i];
        const created = await hs.records.create("documents", {
          title: `${activeDoc.title} (Part ${i + 1})`,
          title_edited: true,
          file: b.path,
          mime_type: "application/pdf",
          file_name: `${slugify(activeDoc.title)}-part-${i + 1}.pdf`,
          doc_type: activeDoc.doc_type || "unknown",
          parse_status: "pending",
          review_status: "needs_review",
          source_kind: "split",
        });
        setDocsMap((cur) => {
          const next = new Map(cur);
          next.set(created.path, created);
          return next;
        });
      }
      setSplitRangesText("");
      setDetailStatus(`Created ${blobs.length} split PDF document(s).`);
      toast.success(`Split into ${blobs.length} PDFs`);
    } catch (err: any) {
      setDetailStatus(err?.message || "Could not split PDF.");
    } finally {
      setSplittingPdf(false);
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
        pinned_wallet: detailPinnedWallet,
        wallet_category: detailPinnedWallet ? detailWalletCategory : activeDoc.wallet_category || "other",
        action_date: detailActionDate ? `${detailActionDate}T12:00:00Z` : null,
        action_kind: detailActionKind || "none",
        action_summary: detailActionSummary.trim() || null,
        review_status: "confirmed",
      };
      if (patch.doc_type !== "unknown" && activeDoc.parse_status === "pending") {
        patch.parse_status = "parsed";
      }
      const updated = await hs.records.update(activeDoc.path, patch);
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

  // Batch Merge to PDF (Task 27)
  const handleMergeSelected = async () => {
    if (!hs || selectedPaths.size < 2 || mergingPdf) return;
    const docs = [...selectedPaths]
      .map((p) => docsMap.get(p))
      .filter((d): d is DocumentRecord => Boolean(d?.file));
    if (docs.length < 2) return;
    setMergingPdf(true);
    try {
      const merged = await hs.blobs.mergeToPdf(docs.map((d) => d.file));
      const created = await hs.records.create("documents", {
        title: `Merged (${docs.length} docs)`,
        title_edited: true,
        file: merged.path,
        mime_type: "application/pdf",
        file_name: `merged-${new Date().toISOString().slice(0, 10)}.pdf`,
        doc_type: "other",
        parse_status: "parsed",
        review_status: "confirmed",
        source_kind: "merge",
      });
      setDocsMap((cur) => {
        const next = new Map(cur);
        next.set(created.path, created);
        return next;
      });
      setSelectedPaths(new Set());
      toast.success(`Merged ${docs.length} documents into a single PDF`);
    } catch (err: any) {
      toast.error(err?.message || "Could not merge selected files.");
    } finally {
      setMergingPdf(false);
    }
  };

  // Clean Human-Readable Archive Export (.zip) (Task 29)
  const handleExportArchive = async () => {
    if (!hs || exportingZip) return;
    const targetDocs =
      selectedPaths.size > 0
        ? [...selectedPaths].map((p) => docsMap.get(p)).filter(Boolean)
        : filteredDocs;
    if (targetDocs.length === 0) {
      toast.error("No documents to export.");
      return;
    }
    setExportingZip(true);
    try {
      const seenNames = new Set<string>();
      const entries: any[] = [];
      const indexRows: any[] = [];
      const csvLines = [
        ["archive_path", "title", "doc_type", "merchant_or_org", "document_date", "amount", "tax_year", "tags"].join(","),
      ];

      for (const doc of targetDocs) {
        const dateStr = formatShortDate(doc.document_date || doc.create_time) || "undated";
        const year = doc.tax_year || (dateStr !== "undated" ? dateStr.slice(0, 4) : "undated");
        const folder = slugify(doc.doc_type || "other");
        const ext = extFromDoc(doc);
        let candidate = `${year}/${folder}/${dateStr}_${slugify(doc.title || doc.file_name)}.${ext}`;
        let suffix = 2;
        while (seenNames.has(candidate)) {
          candidate = `${year}/${folder}/${dateStr}_${slugify(doc.title || doc.file_name)}-${suffix}.${ext}`;
          suffix++;
        }
        seenNames.add(candidate);
        entries.push({ blob: doc.file, path_in_zip: candidate });
        indexRows.push({
          archive_path: candidate,
          path: doc.path,
          title: doc.title,
          doc_type: doc.doc_type,
          merchant_or_org: doc.merchant_or_org,
          document_date: doc.document_date,
          amount: doc.amount,
          tax_year: doc.tax_year,
          tags: doc.tags || [],
        });
        csvLines.push(
          [
            candidate,
            doc.title,
            doc.doc_type,
            doc.merchant_or_org,
            dateStr,
            doc.amount ?? "",
            doc.tax_year ?? "",
            Array.isArray(doc.tags) ? doc.tags.join(";") : "",
          ]
            .map(csvCell)
            .join(","),
        );
      }

      entries.push({ path_in_zip: "index.csv", text_content: csvLines.join("\n") + "\n" });
      entries.push({ path_in_zip: "index.json", text_content: JSON.stringify(indexRows, null, 2) + "\n" });

      const zipBlob = await hs.blobs.exportZip("documents-archive.zip", entries);
      triggerBlobDownload(
        zipBlob,
        `homestead-documents-${new Date().toISOString().slice(0, 10)}.zip`,
      );
      toast.success(`Exported ${targetDocs.length} documents to ZIP archive`);
    } catch (err: any) {
      toast.error(err?.message || "Could not export ZIP archive.");
    } finally {
      setExportingZip(false);
    }
  };

  // Share Guest Packet (Task 27)
  const handlePublishPacket = async (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!hs || publishingPacket) return;
    const targetDocs =
      selectedPaths.size > 0
        ? [...selectedPaths].map((p) => docsMap.get(p)).filter(Boolean)
        : filteredDocs.slice(0, 25);
    if (targetDocs.length === 0) {
      toast.error("No documents selected to share.");
      return;
    }
    setPublishingPacket(true);
    try {
      const files = [...new Set(targetDocs.map((d) => d.file).filter(Boolean))];
      const chosenPerson =
        packetRecipient || sortedPeople.find((p) => p.role === "guest")?.path || sortedPeople[0]?.path;
      const people = chosenPerson ? [chosenPerson] : [];
      const days = Number(packetExpireDays);
      const expire_time =
        Number.isFinite(days) && days > 0
          ? new Date(Date.now() + days * 24 * 60 * 60 * 1000).toISOString()
          : undefined;
      const published = await hs.surfaces.publish("packet", {
        people,
        files,
        ...(expire_time ? { expire_time } : {}),
        data: {
          title: packetTitle.trim() || "Shared Document Packet",
          documents: targetDocs.map((d) => ({
            title: d.title,
            doc_type: d.doc_type,
            merchant_or_org: d.merchant_or_org,
            document_date: d.document_date,
            amount: d.amount,
            summary: d.summary || d.notes || "",
            file: d.file,
            file_name: d.file_name || `${slugify(d.title)}.${extFromDoc(d)}`,
          })),
        },
      });
      setPacketUrl(published?.open_link || published?.url || "");
      toast.success("Guest packet invite created");
    } catch (err: any) {
      toast.error(err?.message || "Could not publish guest packet.");
    } finally {
      setPublishingPacket(false);
    }
  };

  // Ask My Documents (Task 25)
  const handleAskSubmit = async (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!hs || !askPrompt.trim() || asking) return;
    setAsking(true);
    setAskAnswer("");
    setAskCitations([]);
    try {
      const query = askPrompt.trim();
      let topDocs: DocumentRecord[] = [];
      try {
        const hitRes = await hs.records.list("documents", {
          search: query,
          search_mode: "auto",
          max_page_size: 8,
        });
        if (Array.isArray(hitRes?.results) && hitRes.results.length > 0) {
          topDocs = hitRes.results;
        }
      } catch {
        // Fallback below
      }
      if (topDocs.length === 0) {
        topDocs = filteredDocs.slice(0, 8);
      }
      setAskCitations(topDocs);
      const contextBlock = topDocs
        .map(
          (d, idx) =>
            `[${idx + 1}] Title: ${d.title}\nType: ${d.doc_type || "unknown"} | Org: ${d.merchant_or_org || "n/a"} | Date: ${formatShortDate(d.document_date) || "n/a"} | Amount: ${d.amount ?? "n/a"}\nText: ${String(d.extracted_text || d.summary || d.notes || "").slice(0, 1200)}`,
        )
        .join("\n\n");

      const prompt = `Answer the user's question using ONLY the household documents below. Cite document numbers like [1], [2]. If the answer is not in the documents, say so clearly.\n\nDocuments:\n${contextBlock}\n\nQuestion: ${query}`;

      if (typeof hs.ai?.stream === "function") {
        let acc = "";
        const finalRes = await hs.ai.stream(
          { tier: "smart", prompt },
          (delta: string | { text?: string }) => {
            const chunk =
              typeof delta === "string"
                ? delta
                : delta && typeof delta.text === "string"
                  ? delta.text
                  : "";
            if (!chunk) return;
            acc += chunk;
            setAskAnswer(acc);
          },
        );
        if (!acc && finalRes?.text) setAskAnswer(finalRes.text);
      } else if (typeof hs.ai?.generate === "function") {
        const res = await hs.ai.generate({ tier: "smart", prompt });
        setAskAnswer(res?.text || "No answer returned.");
      } else {
        setAskAnswer("AI is not enabled in Homestead Settings.");
      }
    } catch (err: any) {
      setAskAnswer(err?.message || "Could not answer question. Check AI Settings.");
    } finally {
      setAsking(false);
    }
  };

  // Radar & Checklist actions (Task 26)
  const handleActionStatus = async (doc: DocumentRecord, status: "done" | "dismissed") => {
    if (!hs) return;
    try {
      const updated = await hs.records.update(doc.path, { action_status: status });
      setDocsMap((cur) => {
        const next = new Map(cur);
        next.set(updated.path, updated);
        return next;
      });
      toast.success(status === "done" ? "Marked deadline complete" : "Dismissed reminder");
    } catch (err: any) {
      toast.error(err?.message || "Could not update reminder.");
    }
  };

  const handleSeedExpectedYear = async () => {
    if (!hs || seedingYear) return;
    setSeedingYear(true);
    try {
      const res = await hs.handlers.run("radar", {
        action: "seed_expected_year",
        year: checklistYear,
      });
      const expected = await hs.records.listAll("expected_documents");
      setExpectedMap(new Map(expected.map((e: any) => [e.path, e])));
      toast.success(`Seeded ${res?.result?.created ?? 0} expected documents for ${checklistYear}`);
    } catch (err: any) {
      toast.error(err?.message || "Could not generate checklist.");
    } finally {
      setSeedingYear(false);
    }
  };

  // Cases & Rules actions (Task 27)
  const handleCreateCase = async (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!hs || !newCaseTitle.trim()) return;
    try {
      const created = await hs.records.create("document_cases", {
        title: newCaseTitle.trim(),
        status: "open",
        category: newCaseCategory.trim() || "General",
        opened_date: new Date().toISOString(),
      });
      setCasesMap((cur) => new Map(cur).set(created.path, created));
      setNewCaseTitle("");
      toast.success(`Created case ${created.title}`);
    } catch (err: any) {
      toast.error(err?.message || "Could not create case.");
    }
  };

  const handleLinkCase = async (docPath: string, casePath: string) => {
    if (!hs) return;
    try {
      await hs.handlers.run("suggest-links", {
        action: "link_case",
        document_path: docPath,
        case_path: casePath,
      });
      toast.success("Linked document to case");
    } catch (err: any) {
      toast.error(err?.message || "Could not link case.");
    }
  };

  const handleCreateRule = async (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!hs || !newRuleName.trim()) return;
    try {
      const body: Record<string, any> = {
        name: newRuleName.trim(),
        enabled: true,
        priority: sortedRules.length + 1,
      };
      if (newRuleSender.trim()) body.match_sender = newRuleSender.trim();
      if (newRuleText.trim()) body.match_text = newRuleText.trim();
      if (newRuleType !== NONE_VALUE) body.assign_doc_type = newRuleType;
      if (newRuleCustomType.trim()) body.assign_custom_type = newRuleCustomType.trim();
      const tags = parseTags(newRuleTags);
      if (tags.length > 0) body.assign_tags = tags;

      const created = await hs.records.create("document_rules", body);
      setRulesMap((cur) => new Map(cur).set(created.path, created));
      setNewRuleName("");
      setNewRuleSender("");
      setNewRuleText("");
      setNewRuleType(NONE_VALUE);
      setNewRuleCustomType("");
      setNewRuleTags("");
      toast.success(`Added filing rule "${created.name}"`);
    } catch (err: any) {
      toast.error(err?.message || "Could not create rule.");
    }
  };

  const handleToggleRule = async (rule: RuleRecord) => {
    if (!hs) return;
    try {
      const updated = await hs.records.update(rule.path, { enabled: !rule.enabled });
      setRulesMap((cur) => new Map(cur).set(updated.path, updated));
    } catch (err: any) {
      toast.error(err?.message || "Could not update rule.");
    }
  };

  const handleDeleteRule = async (rule: RuleRecord) => {
    if (!hs) return;
    try {
      await hs.records.delete(rule.path);
      setRulesMap((cur) => {
        const next = new Map(cur);
        next.delete(rule.path);
        return next;
      });
      toast(`Deleted rule ${rule.name}`);
    } catch (err: any) {
      toast.error(err?.message || "Could not delete rule.");
    }
  };

  const activeLinkedLabel = linkedReceiptLabel(activeDoc);
  const activeSuggestedLinks = Array.isArray(activeDoc?.ext?.documents?.suggested_links)
    ? activeDoc.ext.documents.suggested_links
    : [];
  const activeAlternates = Array.isArray(activeDoc?.ext?.steward?.alternate_files)
    ? activeDoc.ext.steward.alternate_files
    : [];

  return (
    <div className="min-h-screen bg-background text-foreground">
      <main className="mx-auto max-w-5xl space-y-5 px-4 py-6 sm:px-6 sm:py-8">
        {/* Header */}
        <header className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <h1 className="text-2xl font-semibold tracking-tight text-foreground">Documents</h1>
            <Badge variant="secondary" className="tabular-nums">
              {filteredDocs.length}
            </Badge>
            {needsReviewCount > 0 && (
              <Button
                type="button"
                size="sm"
                variant={needsReviewOnly ? "default" : "outline"}
                onClick={() => setNeedsReviewOnly((v) => !v)}
                className="h-7 gap-1.5 text-xs"
              >
                <Check className="size-3.5" />
                Needs review ({needsReviewCount})
              </Button>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={!hs}
              onClick={() => setAskOpen(true)}
            >
              <MessageSquare className="size-4" />
              Ask
            </Button>
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={!hs}
              onClick={() => setRadarOpen(true)}
            >
              <Bell className="size-4" />
              Radar
              {openActionDocs.length > 0 && (
                <Badge variant="secondary" className="ml-1 px-1.5 py-0 text-[10px] tabular-nums">
                  {openActionDocs.length}
                </Badge>
              )}
            </Button>
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={!hs}
              onClick={() => setCasesRulesOpen(true)}
            >
              <Briefcase className="size-4" />
              Cases & Rules
            </Button>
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
              variant="outline"
              size="sm"
              disabled={!hs || exportingZip}
              onClick={handleExportArchive}
            >
              <Archive className="size-4" />
              {exportingZip ? "Exporting…" : "Export ZIP"}
            </Button>
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={!hs}
              onClick={() => {
                setPacketUrl("");
                setPacketOpen(true);
              }}
            >
              <Share2 className="size-4" />
              Share Packet
            </Button>
            <Button type="button" variant="outline" size="sm" asChild>
              <a href={studioBuildHref} target="_top">
                <Wand2 className="size-4" />
                Build app
              </a>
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

        {/* Quick-Access Wallet Strip (Task 27) */}
        {walletDocs.length > 0 && (
          <section className="space-y-2">
            <div className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
              <CreditCard className="size-3.5" />
              Quick-Access Wallet
            </div>
            <div className="flex gap-2.5 overflow-x-auto pb-1">
              {walletDocs.map((doc) => (
                <button
                  key={doc.path}
                  type="button"
                  onClick={() => openDetail(doc)}
                  className="flex min-w-[180px] shrink-0 flex-col items-start gap-1 rounded-xl border border-border bg-card px-3.5 py-2.5 text-left transition-colors hover:bg-muted/50"
                >
                  <div className="flex w-full items-center justify-between gap-2">
                    <Badge variant="secondary" className="text-[10px] capitalize">
                      {doc.wallet_category || "wallet"}
                    </Badge>
                    <Pin className="size-3 text-primary" />
                  </div>
                  <span className="line-clamp-1 text-sm font-semibold text-foreground">
                    {doc.title}
                  </span>
                  {doc.merchant_or_org && (
                    <span className="line-clamp-1 text-xs text-muted-foreground">
                      {doc.merchant_or_org}
                    </span>
                  )}
                </button>
              ))}
            </div>
          </section>
        )}

        {/* Batch Action Bar when multiple documents selected */}
        {selectedPaths.size > 0 && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-muted/40 px-3.5 py-2 text-sm">
            <span className="font-medium tabular-nums">
              {selectedPaths.size} selected
            </span>
            <div className="flex flex-wrap items-center gap-2">
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => {
                  setPacketUrl("");
                  setPacketOpen(true);
                }}
              >
                <Share2 className="size-3.5" />
                Share Selected
              </Button>
              <Button
                type="button"
                size="sm"
                variant="ghost"
                onClick={() => setSelectedPaths(new Set())}
              >
                Clear
              </Button>
            </div>
          </div>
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
                <Label htmlFor="docs-search">
                  Full-text search {searchingServer ? "…" : ""}
                </Label>
                <div className="relative">
                  <Search className="pointer-events-none absolute left-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
                  <Input
                    id="docs-search"
                    type="search"
                    value={searchQuery}
                    onChange={(e) => setSearchQuery(e.target.value)}
                    placeholder="Search PDF text, emails, merchants, tags…"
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
                ? "Upload a PDF or photo, or connect Gmail or a watched folder under Sources."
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
                    setNeedsReviewOnly(false);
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
                const needsReview = doc.review_status === "needs_review";
                const linkedLabel = linkedReceiptLabel(doc);
                const dateStr = formatShortDate(doc.document_date || doc.create_time);
                const isImage =
                  typeof doc.mime_type === "string" && doc.mime_type.startsWith("image/");
                const snippet = searchQuery.trim()
                  ? buildSnippet(doc.extracted_text || doc.summary, searchQuery)
                  : "";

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
                    className="flex cursor-pointer items-start gap-3 px-4 py-3.5 transition-colors hover:bg-muted/45 focus-visible:bg-muted/45 focus-visible:outline-none"
                  >
                    <div
                      className="pt-2"
                      onClick={(ev) => {
                        ev.stopPropagation();
                      }}
                    >
                      <Checkbox
                        checked={selectedPaths.has(doc.path)}
                        onCheckedChange={() => toggleSelectDoc(doc.path)}
                        aria-label={`Select ${doc.title}`}
                      />
                    </div>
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
                          {doc.custom_type ||
                            DOC_TYPE_LABEL.get(doc.doc_type || "unknown") ||
                            doc.doc_type ||
                            "Unclassified"}
                        </Badge>
                        {doc.source_label && (
                          <Badge variant="outline" className="text-[10px]">
                            {doc.source_label}
                          </Badge>
                        )}
                        {needsReview && (
                          <Badge
                            variant="secondary"
                            className="bg-warn-soft text-[11px] font-medium text-warn-ink"
                          >
                            Needs review
                          </Badge>
                        )}
                        {linkedLabel && (
                          <Badge
                            variant="secondary"
                            className="gap-1 bg-ok-soft text-[11px] font-medium text-ok-ink"
                          >
                            <CheckCircle2 className="size-3" />
                            {linkedLabel}
                          </Badge>
                        )}
                        {doc.action_date && doc.action_status !== "done" && doc.action_status !== "dismissed" && (
                          <Badge variant="outline" className="gap-1 text-[11px]">
                            <Bell className="size-3" />
                            {doc.action_kind}: {formatShortDate(doc.action_date)}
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
                            {doc.tags.map((t: string) => `#${t}`).join(" ")}
                          </span>
                        )}
                      </div>
                      {snippet && (
                        <p className="line-clamp-2 text-xs text-muted-foreground">{snippet}</p>
                      )}
                    </div>
                    {needsReview && (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        className="shrink-0"
                        onClick={(ev) => handleQuickConfirm(doc, ev)}
                      >
                        <Check className="size-3.5" />
                        Confirm
                      </Button>
                    )}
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

      {/* Ask My Documents Dialog (Task 25) */}
      <Dialog open={askOpen} onOpenChange={setAskOpen}>
        <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-xl">
          <DialogHeader>
            <DialogTitle>Ask My Documents</DialogTitle>
            <DialogDescription>
              Ask a question across your household documents with grounded source citations.
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={handleAskSubmit} className="space-y-3">
            <div className="flex gap-2">
              <Input
                value={askPrompt}
                onChange={(e) => setAskPrompt(e.target.value)}
                placeholder="e.g. What is our auto insurance deductible?"
                required
              />
              <Button type="submit" disabled={asking || !askPrompt.trim()}>
                <Sparkles className="size-4" />
                {asking ? "Asking…" : "Ask"}
              </Button>
            </div>
            {askAnswer && (
              <div className="whitespace-pre-wrap rounded-lg border border-border bg-muted/30 p-3.5 text-sm">
                {askAnswer}
              </div>
            )}
            {askCitations.length > 0 && (
              <div className="space-y-1.5">
                <Label className="text-xs text-muted-foreground">Referenced documents</Label>
                <div className="flex flex-wrap gap-1.5">
                  {askCitations.map((doc, i) => (
                    <Button
                      key={doc.path}
                      type="button"
                      size="sm"
                      variant="outline"
                      className="h-7 text-xs"
                      onClick={() => {
                        setAskOpen(false);
                        openDetail(doc);
                      }}
                    >
                      [{i + 1}] {doc.title}
                    </Button>
                  ))}
                </div>
              </div>
            )}
          </form>
        </DialogContent>
      </Dialog>

      {/* Radar & Annual Tax Checklist Dialog (Task 26) */}
      <Dialog open={radarOpen} onOpenChange={setRadarOpen}>
        <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>Document Radar & Annual Checklist</DialogTitle>
            <DialogDescription>
              Track extracted renewals and due dates, and check off recurring annual tax forms.
            </DialogDescription>
          </DialogHeader>

          <Tabs defaultValue="deadlines" className="space-y-4">
            <TabsList>
              <TabsTrigger value="deadlines">
                Upcoming Deadlines ({openActionDocs.length})
              </TabsTrigger>
              <TabsTrigger value="checklist">
                Annual Checklist ({yearExpectedDocs.length})
              </TabsTrigger>
            </TabsList>

            <TabsContent value="deadlines" className="space-y-2.5">
              {openActionDocs.length === 0 ? (
                <p className="text-sm text-muted-foreground">
                  No open renewals, due dates, or expirations right now.
                </p>
              ) : (
                <ul className="divide-y divide-border rounded-lg border border-border">
                  {openActionDocs.map((doc) => (
                    <li
                      key={doc.path}
                      className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5"
                    >
                      <div className="space-y-0.5">
                        <button
                          type="button"
                          onClick={() => {
                            setRadarOpen(false);
                            openDetail(doc);
                          }}
                          className="text-left text-sm font-medium hover:underline"
                        >
                          {doc.title}
                        </button>
                        <div className="text-xs text-muted-foreground">
                          <span className="capitalize">{doc.action_kind}</span> on{" "}
                          <span className="font-medium tabular-nums">
                            {formatShortDate(doc.action_date)}
                          </span>
                          {doc.action_summary ? ` — ${doc.action_summary}` : ""}
                        </div>
                      </div>
                      <div className="flex items-center gap-1.5">
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          onClick={() => handleActionStatus(doc, "done")}
                        >
                          Done
                        </Button>
                        <Button
                          type="button"
                          size="sm"
                          variant="ghost"
                          onClick={() => handleActionStatus(doc, "dismissed")}
                        >
                          Dismiss
                        </Button>
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </TabsContent>

            <TabsContent value="checklist" className="space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <Label htmlFor="checklist-year">Year</Label>
                  <Input
                    id="checklist-year"
                    type="number"
                    value={checklistYear}
                    onChange={(e) => setChecklistYear(Number(e.target.value) || new Date().getFullYear())}
                    className="w-24"
                  />
                </div>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  disabled={seedingYear}
                  onClick={handleSeedExpectedYear}
                >
                  <FilePlus2 className="size-4" />
                  {seedingYear ? "Generating…" : `Generate from ${checklistYear - 1}`}
                </Button>
              </div>
              {yearExpectedDocs.length === 0 ? (
                <p className="text-sm text-muted-foreground">
                  No expected documents for {checklistYear} yet. Generate from last year&apos;s tax forms or renewals.
                </p>
              ) : (
                <ul className="divide-y divide-border rounded-lg border border-border">
                  {yearExpectedDocs.map((item) => (
                    <li
                      key={item.path}
                      className="flex items-center justify-between gap-2 px-3.5 py-2.5 text-sm"
                    >
                      <div>
                        <div className="font-medium">{item.label}</div>
                        <div className="text-xs text-muted-foreground">
                          {item.merchant_or_org || item.doc_type || "Recurring"}
                          {item.expected_month ? ` · Usually arrives month ${item.expected_month}` : ""}
                        </div>
                      </div>
                      <Badge
                        variant="secondary"
                        className={cn(
                          "capitalize",
                          item.status === "received" && "bg-ok-soft text-ok-ink",
                          item.status === "waiting" && "bg-warn-soft text-warn-ink",
                        )}
                      >
                        {item.status}
                      </Badge>
                    </li>
                  ))}
                </ul>
              )}
            </TabsContent>
          </Tabs>
        </DialogContent>
      </Dialog>

      {/* Cases & Filing Rules Dialog (Task 27) */}
      <Dialog open={casesRulesOpen} onOpenChange={setCasesRulesOpen}>
        <DialogContent className="max-h-[85vh] overflow-y-auto sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>Cases & Custom Filing Rules</DialogTitle>
            <DialogDescription>
              Group related documents into cases and define automatic household filing rules.
            </DialogDescription>
          </DialogHeader>

          <Tabs defaultValue="cases" className="space-y-4">
            <TabsList>
              <TabsTrigger value="cases">Cases ({sortedCases.length})</TabsTrigger>
              <TabsTrigger value="rules">
                <SlidersHorizontal className="mr-1.5 size-3.5" />
                Filing Rules ({sortedRules.length})
              </TabsTrigger>
            </TabsList>

            <TabsContent value="cases" className="space-y-4">
              <form onSubmit={handleCreateCase} className="flex flex-col gap-2 sm:flex-row">
                <Input
                  value={newCaseTitle}
                  onChange={(e) => setNewCaseTitle(e.target.value)}
                  placeholder="Case title (e.g. 2026 Dental Claim)"
                  required
                />
                <Input
                  value={newCaseCategory}
                  onChange={(e) => setNewCaseCategory(e.target.value)}
                  placeholder="Category"
                  className="sm:w-36"
                />
                <Button type="submit" disabled={!newCaseTitle.trim()}>
                  <Plus className="size-4" />
                  Create
                </Button>
              </form>
              {sortedCases.length === 0 ? (
                <p className="text-sm text-muted-foreground">No document cases yet.</p>
              ) : (
                <ul className="divide-y divide-border rounded-lg border border-border">
                  {sortedCases.map((c) => (
                    <li
                      key={c.path}
                      className="flex items-center justify-between gap-2 px-3.5 py-2.5 text-sm"
                    >
                      <div>
                        <div className="font-medium">{c.title}</div>
                        <div className="text-xs text-muted-foreground">
                          {c.category || "General"}
                          {c.opened_date ? ` · Opened ${formatShortDate(c.opened_date)}` : ""}
                        </div>
                      </div>
                      <Badge variant="secondary" className="capitalize">
                        {c.status || "open"}
                      </Badge>
                    </li>
                  ))}
                </ul>
              )}
            </TabsContent>

            <TabsContent value="rules" className="space-y-4">
              <form onSubmit={handleCreateRule} className="space-y-2.5 rounded-lg border border-border p-3">
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  <Input
                    value={newRuleName}
                    onChange={(e) => setNewRuleName(e.target.value)}
                    placeholder="Rule name (e.g. HOA Statements)"
                    required
                  />
                  <Input
                    value={newRuleSender}
                    onChange={(e) => setNewRuleSender(e.target.value)}
                    placeholder="Match sender (e.g. billing@hoa.org)"
                  />
                </div>
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                  <Input
                    value={newRuleText}
                    onChange={(e) => setNewRuleText(e.target.value)}
                    placeholder="Match text (optional)"
                  />
                  <Input
                    value={newRuleCustomType}
                    onChange={(e) => setNewRuleCustomType(e.target.value)}
                    placeholder="Custom type (e.g. HOA)"
                  />
                  <Input
                    value={newRuleTags}
                    onChange={(e) => setNewRuleTags(e.target.value)}
                    placeholder="Tags (comma-separated)"
                  />
                </div>
                <div className="flex items-center justify-between gap-2">
                  <Select value={newRuleType} onValueChange={setNewRuleType}>
                    <SelectTrigger className="w-48">
                      <SelectValue placeholder="Assign built-in type" />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={NONE_VALUE}>Keep detected type</SelectItem>
                      {DOC_TYPES.filter((t) => t.id !== "unknown").map((t) => (
                        <SelectItem key={t.id} value={t.id}>
                          {t.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <Button type="submit" size="sm" disabled={!newRuleName.trim()}>
                    <Plus className="size-4" />
                    Add rule
                  </Button>
                </div>
              </form>

              {sortedRules.length === 0 ? (
                <p className="text-sm text-muted-foreground">No custom filing rules yet.</p>
              ) : (
                <ul className="divide-y divide-border rounded-lg border border-border">
                  {sortedRules.map((rule) => (
                    <li
                      key={rule.path}
                      className="flex items-center justify-between gap-2 px-3.5 py-2.5 text-sm"
                    >
                      <div className="space-y-0.5">
                        <div className="font-medium">{rule.name}</div>
                        <div className="text-xs text-muted-foreground">
                          {[
                            rule.match_sender ? `sender: ${rule.match_sender}` : "",
                            rule.match_text ? `text: ${rule.match_text}` : "",
                            rule.assign_custom_type ? `→ ${rule.assign_custom_type}` : "",
                          ]
                            .filter(Boolean)
                            .join(" · ")}
                        </div>
                      </div>
                      <div className="flex items-center gap-2">
                        <Switch
                          checked={rule.enabled !== false}
                          onCheckedChange={() => handleToggleRule(rule)}
                        />
                        <Button
                          type="button"
                          size="sm"
                          variant="ghost"
                          onClick={() => handleDeleteRule(rule)}
                          className="text-destructive"
                        >
                          <Trash2 className="size-3.5" />
                        </Button>
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </TabsContent>
          </Tabs>
        </DialogContent>
      </Dialog>

      {/* Share Expiring Guest Packet Dialog (Task 27) */}
      <Dialog open={packetOpen} onOpenChange={setPacketOpen}>
        <DialogContent className="sm:max-w-lg">
          <form onSubmit={handlePublishPacket} className="space-y-4">
            <DialogHeader>
              <DialogTitle>Share Document Packet</DialogTitle>
              <DialogDescription>
                Create a read-only invite link for your CPA, insurer, or lender with{" "}
                {selectedPaths.size > 0 ? `${selectedPaths.size} selected` : `the current filtered`}{" "}
                documents.
              </DialogDescription>
            </DialogHeader>
            <div className="space-y-1.5">
              <Label htmlFor="packet-title">Packet title</Label>
              <Input
                id="packet-title"
                value={packetTitle}
                onChange={(e) => setPacketTitle(e.target.value)}
                required
              />
            </div>
            {sortedPeople.length > 0 && (
              <div className="space-y-1.5">
                <Label htmlFor="packet-recipient">Recipient</Label>
                <Select
                  value={
                    packetRecipient ||
                    sortedPeople.find((p) => p.role === "guest")?.path ||
                    sortedPeople[0]?.path ||
                    ""
                  }
                  onValueChange={setPacketRecipient}
                >
                  <SelectTrigger id="packet-recipient">
                    <SelectValue placeholder="Choose recipient" />
                  </SelectTrigger>
                  <SelectContent>
                    {sortedPeople.map((p) => (
                      <SelectItem key={p.path} value={p.path}>
                        {p.display_name || p.id}
                        {p.role === "guest" ? " (Guest)" : ""}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            )}
            <div className="space-y-1.5">
              <Label htmlFor="packet-expiry">Link expires</Label>
              <Select value={packetExpireDays} onValueChange={setPacketExpireDays}>
                <SelectTrigger id="packet-expiry">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="7">In 7 days</SelectItem>
                  <SelectItem value="30">In 30 days</SelectItem>
                  <SelectItem value="90">In 90 days</SelectItem>
                  <SelectItem value="0">Never</SelectItem>
                </SelectContent>
              </Select>
            </div>
            {packetUrl && (
              <div className="space-y-1.5 rounded-lg border border-border bg-muted/40 p-3 text-xs">
                <div className="font-medium">Invite link ready:</div>
                <code className="block break-all">{packetUrl}</code>
              </div>
            )}
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setPacketOpen(false)}>
                Close
              </Button>
              <Button type="submit" disabled={publishingPacket}>
                <Share2 className="size-4" />
                {publishingPacket ? "Creating…" : "Create invite link"}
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
                  {[activeDoc.file_name, activeDoc.source_label, activeDoc.source_sender]
                    .filter(Boolean)
                    .join(" · ") || "Inspect metadata, download the original file, or re-run AI classification."}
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
                  Download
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
                <Button
                  type="button"
                  variant={detailPinnedWallet ? "secondary" : "outline"}
                  size="sm"
                  onClick={() => setDetailPinnedWallet((p) => !p)}
                >
                  <Pin className="size-4" />
                  {detailPinnedWallet ? "Pinned in Wallet" : "Pin to Wallet"}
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

              {detailPinnedWallet && (
                <div className="space-y-1.5">
                  <Label htmlFor="detail-wallet-cat">Wallet category</Label>
                  <Select value={detailWalletCategory} onValueChange={setDetailWalletCategory}>
                    <SelectTrigger id="detail-wallet-cat" className="w-full">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {WALLET_CATEGORIES.map((w) => (
                        <SelectItem key={w.id} value={w.id}>
                          {w.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
              )}

              {/* Suggested Links & Cases */}
              {sortedCases.length > 0 && (
                <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border p-2.5 text-xs">
                  <Link2 className="size-3.5 text-muted-foreground" />
                  <span className="text-muted-foreground">Link to case:</span>
                  {sortedCases.slice(0, 4).map((c) => (
                    <Button
                      key={c.path}
                      type="button"
                      size="sm"
                      variant="outline"
                      className="h-6 px-2 text-xs"
                      onClick={() => handleLinkCase(activeDoc.path, c.path)}
                    >
                      {c.title}
                    </Button>
                  ))}
                </div>
              )}

              {activeSuggestedLinks.length > 0 && (
                <div className="space-y-1 rounded-lg border border-border bg-muted/25 p-2.5 text-xs">
                  <div className="font-medium text-muted-foreground">Related documents</div>
                  <div className="flex flex-wrap gap-1.5">
                    {activeSuggestedLinks.map((s: any) => (
                      <Button
                        key={s.path}
                        type="button"
                        size="sm"
                        variant="outline"
                        className="h-6 px-2 text-xs"
                        onClick={() => {
                          const target = docsMap.get(s.path);
                          if (target) openDetail(target);
                        }}
                      >
                        {s.title || s.path}
                      </Button>
                    ))}
                  </div>
                </div>
              )}

              {activeAlternates.length > 0 && (
                <div className="space-y-1 rounded-lg border border-border bg-muted/25 p-2.5 text-xs text-muted-foreground">
                  <div className="font-medium">
                    Merged duplicate files preserved ({activeAlternates.length})
                  </div>
                </div>
              )}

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

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                  <div className="space-y-1.5">
                    <Label htmlFor="detail-action-date">Deadline / Renewal</Label>
                    <Input
                      id="detail-action-date"
                      type="date"
                      value={detailActionDate}
                      onChange={(e) => setDetailActionDate(e.target.value)}
                    />
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="detail-action-kind">Reminder kind</Label>
                    <Select value={detailActionKind} onValueChange={setDetailActionKind}>
                      <SelectTrigger id="detail-action-kind" className="w-full">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="none">None</SelectItem>
                        <SelectItem value="due">Due</SelectItem>
                        <SelectItem value="renewal">Renewal</SelectItem>
                        <SelectItem value="expiration">Expiration</SelectItem>
                        <SelectItem value="follow_up">Follow up</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="detail-action-summary">Reminder note</Label>
                    <Input
                      id="detail-action-summary"
                      value={detailActionSummary}
                      onChange={(e) => setDetailActionSummary(e.target.value)}
                      placeholder="e.g. Renew policy"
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

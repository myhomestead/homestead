import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  CheckCircle2,
  Download,
  FileText,
  HeartHandshake,
  Pencil,
  Plus,
  RefreshCw,
  Sparkles,
  Stethoscope,
  Trash2,
  Upload,
} from "lucide-react";
import { toast } from "@homestead/ui";
import { connect as connectHomestead } from "@homestead/sdk";
import { cn } from "@homestead/ui";
import { Alert, AlertDescription } from "@homestead/ui";
import { Badge } from "@homestead/ui";
import { Button } from "@homestead/ui";
import { Card, CardContent, CardHeader, CardTitle } from "@homestead/ui";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@homestead/ui";
import { Input } from "@homestead/ui";
import { Label } from "@homestead/ui";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@homestead/ui";
import { Skeleton } from "@homestead/ui";
import { Toaster } from "@homestead/ui";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@homestead/ui";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@homestead/ui";
import { Textarea } from "@homestead/ui";
import { EmptyState } from "@homestead/ui";
import {
  type CharitableReceipt,
  type HsaReceipt,
  type PageClient,
  type PersonAccount,
  GIFT_TYPES,
  HSA_CATEGORIES,
  MAX_FILE_BYTES,
  deductibleAmount,
  effectiveTaxYear,
  fmtDate,
  fmtMoney,
  missingSubstantiation,
  needsValue,
  todayDateStr,
} from "./types";

const ALL_VALUE = "__all__";
const NONE_VALUE = "__none__";

interface BreakdownEntry {
  label: string;
  count: number;
  total: number;
}

function BreakdownBars({ entries }: { entries: BreakdownEntry[] }) {
  const max = entries.reduce((m, e) => Math.max(m, e.total), 0);
  return (
    <div className="space-y-3">
      {entries.map((e) => {
        const pct = max > 0 ? Math.max(4, Math.round((e.total / max) * 100)) : 0;
        return (
          <div key={e.label} className="space-y-1.5">
            <div className="flex items-center justify-between text-sm">
              <span className="truncate font-medium text-foreground">
                {e.label}{" "}
                <span className="font-normal text-muted-foreground">({e.count})</span>
              </span>
              <span className="font-semibold tabular-nums text-foreground">
                {fmtMoney(e.total)}
              </span>
            </div>
            <div className="h-2 w-full overflow-hidden rounded-full bg-muted">
              <div
                className="h-full rounded-full bg-primary transition-all duration-300"
                style={{ width: `${pct}%` }}
              />
            </div>
          </div>
        );
      })}
    </div>
  );
}

interface HsaFormState {
  merchant: string;
  amount: string;
  service_date: string;
  category: HsaReceipt["category"];
  status: HsaReceipt["status"];
  person: string;
  patient: string;
  notes: string;
}

interface CharFormState {
  organization: string;
  organization_ein: string;
  donation_date: string;
  tax_year: string;
  gift_type: CharitableReceipt["gift_type"];
  amount: string;
  value_received: string;
  source: CharitableReceipt["source"];
  person: string;
  status: CharitableReceipt["status"];
  description_of_property: string;
  goods_or_services: string;
  notes: string;
}

function emptyHsaForm(): HsaFormState {
  return {
    merchant: "",
    amount: "",
    service_date: todayDateStr(),
    category: "Medical",
    status: "Stored",
    person: "",
    patient: "",
    notes: "",
  };
}

function emptyCharForm(): CharFormState {
  return {
    organization: "",
    organization_ein: "",
    donation_date: todayDateStr(),
    tax_year: "",
    gift_type: "Cash",
    amount: "",
    value_received: "",
    source: "Self",
    person: "",
    status: "Unclaimed",
    description_of_property: "",
    goods_or_services: "",
    notes: "",
  };
}

export function App() {
  const hsRef = useRef<PageClient | null>(null);

  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string>("");
  const [hsaRecords, setHsaRecords] = useState<HsaReceipt[]>([]);
  const [charRecords, setCharRecords] = useState<CharitableReceipt[]>([]);
  const [people, setPeople] = useState<PersonAccount[]>([]);
  const [hasDocumentsApp, setHasDocumentsApp] = useState(false);
  const [syncingDocs, setSyncingDocs] = useState(false);

  const [activeTab, setActiveTab] = useState<"medical" | "charitable">(() => {
    const params = new URLSearchParams(window.location.search);
    return params.get("tab") === "charitable" ? "charitable" : "medical";
  });

  // Medical filters
  const [hsaStatusFilter, setHsaStatusFilter] = useState<string>("");
  const [hsaCategoryFilter, setHsaCategoryFilter] = useState<string>("");
  const [hsaPersonFilter, setHsaPersonFilter] = useState<string>("");

  // Charitable filters
  const [selectedCharYear, setSelectedCharYear] = useState<number | null>(() => {
    const params = new URLSearchParams(window.location.search);
    const y = params.get("year");
    if (y) {
      const parsed = Number(y);
      if (Number.isInteger(parsed)) return parsed;
    }
    return null;
  });
  const [charStatusFilter, setCharStatusFilter] = useState<string>("");

  // HSA Dialog state
  const [hsaDialogOpen, setHsaDialogOpen] = useState(false);
  const [editingHsaPath, setEditingHsaPath] = useState<string | null>(null);
  const [hsaForm, setHsaForm] = useState<HsaFormState>(emptyHsaForm);
  const [hsaFile, setHsaFile] = useState<File | null>(null);
  const [pendingHsaBlob, setPendingHsaBlob] = useState<string | null>(null);
  const [hsaFormStatus, setHsaFormStatus] = useState("");
  const [hsaExtracting, setHsaExtracting] = useState(false);
  const [hsaSaving, setHsaSaving] = useState(false);

  // Charitable Dialog state
  const [charDialogOpen, setCharDialogOpen] = useState(false);
  const [editingCharPath, setEditingCharPath] = useState<string | null>(null);
  const [charForm, setCharForm] = useState<CharFormState>(emptyCharForm);
  const [charFile, setCharFile] = useState<File | null>(null);
  const [pendingCharBlob, setPendingCharBlob] = useState<string | null>(null);
  const [charFormStatus, setCharFormStatus] = useState("");
  const [charExtracting, setCharExtracting] = useState(false);
  const [charSaving, setCharSaving] = useState(false);

  const peopleByPath = useMemo(() => {
    const map = new Map<string, PersonAccount>();
    for (const p of people) map.set(p.path, p);
    return map;
  }, [people]);

  const sortedPeople = useMemo(
    () =>
      [...people].sort((a, b) =>
        String(a.display_name || a.name || "").localeCompare(
          String(b.display_name || b.name || ""),
        ),
      ),
    [people],
  );

  const personName = useCallback(
    (path?: string) => {
      if (!path) return "";
      const p = peopleByPath.get(path);
      return (p && (p.display_name || p.name)) || path;
    },
    [peopleByPath],
  );

  const loadReceipts = useCallback(async (client: PageClient) => {
    const [hsa, charitable, peopleList] = await Promise.all([
      client.records.listAll<HsaReceipt>("hsa_receipts", { order_by: "-service_date" }),
      client.records.listAll<CharitableReceipt>("charitable_receipts", {
        order_by: "-donation_date",
      }),
      client.records.listAll<PersonAccount>("people").catch(() => []),
    ]);
    setHsaRecords(hsa);
    setCharRecords(charitable);
    setPeople(peopleList);
  }, []);

  useEffect(() => {
    let stopHsa: (() => void) | null = null;
    let stopChar: (() => void) | null = null;
    let cancelled = false;

    async function init() {
      try {
        const hs = (await connectHomestead()) as unknown as PageClient;
        if (cancelled) return;
        hsRef.current = hs;

        await Promise.all([
          loadReceipts(hs),
          hs.records
            .list("documents", { max_page_size: 1 })
            .then(() => {
              if (!cancelled) setHasDocumentsApp(true);
            })
            .catch(() => {
              if (!cancelled) setHasDocumentsApp(false);
            }),
        ]);

        if (cancelled) return;

        stopHsa = hs.records.watch<HsaReceipt>("hsa_receipts", (change) => {
          setHsaRecords((prev) => {
            if (change.op === "remove") {
              return prev.filter((r) => r.path !== change.path);
            }
            if (change.record) {
              const exists = prev.some((r) => r.path === change.path);
              return exists
                ? prev.map((r) => (r.path === change.path ? change.record! : r))
                : [change.record, ...prev];
            }
            return prev;
          });
        });

        stopChar = hs.records.watch<CharitableReceipt>("charitable_receipts", (change) => {
          setCharRecords((prev) => {
            if (change.op === "remove") {
              return prev.filter((r) => r.path !== change.path);
            }
            if (change.record) {
              const exists = prev.some((r) => r.path === change.path);
              return exists
                ? prev.map((r) => (r.path === change.path ? change.record! : r))
                : [change.record, ...prev];
            }
            return prev;
          });
        });
      } catch (err) {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : "Could not connect to Homestead.");
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    }

    init();

    return () => {
      cancelled = true;
      stopHsa?.();
      stopChar?.();
    };
  }, [loadReceipts]);

  // Derived Medical / HSA data
  const hsaStoredTotal = useMemo(
    () =>
      hsaRecords
        .filter((r) => r.status !== "Reimbursed")
        .reduce((sum, r) => sum + (Number(r.amount) || 0), 0),
    [hsaRecords],
  );

  const hsaReimbursedTotal = useMemo(
    () =>
      hsaRecords
        .filter((r) => r.status === "Reimbursed")
        .reduce((sum, r) => sum + (Number(r.amount) || 0), 0),
    [hsaRecords],
  );

  const hsaCategoryBreakdown = useMemo<BreakdownEntry[]>(() => {
    return HSA_CATEGORIES.map((cat) => {
      const matching = hsaRecords.filter((r) => r.category === cat);
      return {
        label: cat,
        count: matching.length,
        total: matching.reduce((s, r) => s + (Number(r.amount) || 0), 0),
      };
    }).filter((e) => e.count > 0);
  }, [hsaRecords]);

  const filteredHsa = useMemo(() => {
    return hsaRecords
      .filter((r) => {
        if (hsaStatusFilter && r.status !== hsaStatusFilter) return false;
        if (hsaCategoryFilter && r.category !== hsaCategoryFilter) return false;
        if (hsaPersonFilter && r.person !== hsaPersonFilter) return false;
        return true;
      })
      .sort((a, b) => String(b.service_date || "").localeCompare(String(a.service_date || "")));
  }, [hsaRecords, hsaStatusFilter, hsaCategoryFilter, hsaPersonFilter]);

  const filteredHsaSum = useMemo(
    () => filteredHsa.reduce((s, r) => s + (Number(r.amount) || 0), 0),
    [filteredHsa],
  );

  // Derived Charitable data
  const charYears = useMemo(() => {
    const currentYear = new Date().getFullYear();
    const set = new Set<number>([currentYear]);
    for (const r of charRecords) set.add(effectiveTaxYear(r));
    return [...set].sort((a, b) => b - a);
  }, [charRecords]);

  const activeCharYear = useMemo(() => {
    const currentYear = new Date().getFullYear();
    if (selectedCharYear !== null && charYears.includes(selectedCharYear)) {
      return selectedCharYear;
    }
    const hasCurrent = charRecords.some((r) => effectiveTaxYear(r) === currentYear);
    return hasCurrent ? currentYear : charYears[0];
  }, [selectedCharYear, charYears, charRecords]);

  const charForYear = useMemo(
    () => charRecords.filter((r) => effectiveTaxYear(r) === activeCharYear),
    [charRecords, activeCharYear],
  );

  const charDeductibleTotal = useMemo(
    () => charForYear.reduce((s, r) => s + deductibleAmount(r), 0),
    [charForYear],
  );

  const charDafTotal = useMemo(
    () =>
      charForYear
        .filter((r) => r.source === "DAF")
        .reduce((s, r) => s + (Number(r.amount) || 0), 0),
    [charForYear],
  );

  const charAttentionCount = useMemo(
    () => charForYear.filter((r) => needsValue(r) || missingSubstantiation(r)).length,
    [charForYear],
  );

  const charOrgBreakdown = useMemo<BreakdownEntry[]>(() => {
    const map = new Map<string, BreakdownEntry>();
    for (const r of charForYear) {
      const key = r.organization || "Unknown";
      const prev = map.get(key) || { label: key, count: 0, total: 0 };
      prev.count += 1;
      prev.total += deductibleAmount(r);
      map.set(key, prev);
    }
    return [...map.values()].sort((a, b) => b.total - a.total);
  }, [charForYear]);

  const populatedCharYears = useMemo(() => {
    return charYears
      .filter((y) => charRecords.some((r) => effectiveTaxYear(r) === y))
      .map((y) => {
        const yRecs = charRecords.filter((r) => effectiveTaxYear(r) === y);
        const cash = yRecs
          .filter((r) => r.gift_type === "Cash")
          .reduce((s, r) => s + deductibleAmount(r), 0);
        const nonCash = yRecs
          .filter((r) => r.gift_type !== "Cash")
          .reduce((s, r) => s + deductibleAmount(r), 0);
        return {
          year: y,
          count: yRecs.length,
          cash,
          nonCash,
          deductible: cash + nonCash,
        };
      });
  }, [charYears, charRecords]);

  const filteredChar = useMemo(() => {
    return charForYear
      .filter((r) => !charStatusFilter || r.status === charStatusFilter)
      .sort((a, b) => String(b.donation_date || "").localeCompare(String(a.donation_date || "")));
  }, [charForYear, charStatusFilter]);

  // Actions
  const downloadBlob = async (blobPath: string, fallbackName: string) => {
    const hs = hsRef.current;
    if (!hs) return;
    try {
      const blob = await hs.blobs.download(blobPath);
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = fallbackName || "receipt";
      document.body.append(a);
      a.click();
      a.remove();
      window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not download file.");
    }
  };

  const handleSyncDocuments = async () => {
    const hs = hsRef.current;
    if (!hs) return;
    setSyncingDocs(true);
    setError("");
    try {
      let imported = 0;
      const docs = await hs.records.listAll<any>("documents", { max_page_size: 100 }).catch(() => []);
      for (const doc of docs) {
        if (doc.ext?.receipts?.linked_resource) continue;
        const fallbackDate = doc.create_time || doc.update_time || new Date().toISOString();
        if (doc.doc_type === "medical-receipt") {
          const body: Record<string, any> = {
            merchant: doc.merchant_or_org || doc.title || "Unknown provider",
            service_date: doc.document_date || fallbackDate,
            amount: typeof doc.amount === "number" && doc.amount > 0 ? doc.amount : 0,
            category: ["Medical", "Dental", "Vision", "Rx"].includes(doc.category) ? doc.category : "Medical",
            status: "Stored",
            source_document: doc.path,
          };
          if (doc.file) body.receipt_file = doc.file;
          if (doc.person_name) body.patient = doc.person_name;
          if (Array.isArray(doc.people) && doc.people[0]) body.person = doc.people[0];
          if (doc.notes || doc.summary) body.notes = doc.notes || doc.summary;
          const created = await hs.records.create("hsa_receipts", body);
          await hs.records.update(doc.path, {
            ext: { receipts: { linked_resource: created.path, label: "Saved as an HSA receipt" } },
          });
          imported += 1;
        } else if (doc.doc_type === "charitable-donation-receipt") {
          const amount = typeof doc.amount === "number" && doc.amount > 0 ? doc.amount : null;
          const body: Record<string, any> = {
            organization: doc.merchant_or_org || doc.title || "Unknown organization",
            donation_date: doc.document_date || fallbackDate,
            gift_type: amount ? "Cash" : doc.description_of_property ? "Goods" : "Other",
            source: doc.donor_advised_fund ? "DAF" : "Self",
            status: "Unclaimed",
            source_document: doc.path,
          };
          if (doc.file) body.receipt_file = doc.file;
          if (amount) body.amount = amount;
          if (doc.organization_ein) body.organization_ein = doc.organization_ein;
          if (doc.tax_year) body.tax_year = doc.tax_year;
          if (doc.person_name) body.donor = doc.person_name;
          if (Array.isArray(doc.people) && doc.people[0]) body.person = doc.people[0];
          if (doc.notes || doc.summary) body.notes = doc.notes || doc.summary;
          const created = await hs.records.create("charitable_receipts", body);
          await hs.records.update(doc.path, {
            ext: { receipts: { linked_resource: created.path, label: "Saved as a charitable receipt" } },
          });
          imported += 1;
        }
      }
      await loadReceipts(hs);
      toast.success(
        imported > 0
          ? `Imported ${imported} ${imported === 1 ? "receipt" : "receipts"} from Documents`
          : "Already up to date with Documents",
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not sync from Documents.");
    } finally {
      setSyncingDocs(false);
    }
  };

  // HSA Dialog handlers
  const openHsaDialog = (rec?: HsaReceipt) => {
    setEditingHsaPath(rec ? rec.path : null);
    setPendingHsaBlob(rec?.receipt_file || null);
    setHsaFile(null);
    setHsaFormStatus("");
    if (rec) {
      setHsaForm({
        merchant: rec.merchant || "",
        amount: typeof rec.amount === "number" ? String(rec.amount) : "",
        service_date: fmtDate(rec.service_date) || todayDateStr(),
        category: rec.category || "Medical",
        status: rec.status || "Stored",
        person: rec.person || "",
        patient: rec.patient || "",
        notes: rec.notes || "",
      });
    } else {
      setHsaForm(emptyHsaForm());
    }
    setHsaDialogOpen(true);
  };

  const handleHsaAiExtract = async () => {
    const hs = hsRef.current;
    if (!hs || !hsaFile) return;
    if (hsaFile.size > MAX_FILE_BYTES) {
      setHsaFormStatus("File is too large (max 10 MB).");
      return;
    }
    setHsaExtracting(true);
    setHsaFormStatus("Reading receipt with AI…");
    try {
      const caps = await hs.ai.capabilities();
      if (!caps.available || (caps.tiers && caps.tiers.vision === false)) {
        setHsaFormStatus("Vision AI is not configured in Homestead Settings.");
        return;
      }
      const blob = await hs.blobs.upload(hsaFile);
      setPendingHsaBlob(blob.path);
      const res = await hs.ai.extract<{
        merchant?: string;
        service_date?: string;
        amount?: number;
        category?: HsaReceipt["category"];
        patient?: string;
      }>({
        tier: "vision",
        blobs: [blob.path],
        system:
          "Extract merchant, service_date (YYYY-MM-DD), amount (number), category (Medical, Dental, Vision, or Rx), and patient from this medical receipt.",
        prompt: "Read this medical/HSA receipt.",
        schema: {
          type: "object",
          properties: {
            merchant: { type: "string" },
            service_date: { type: "string" },
            amount: { type: "number" },
            category: { type: "string", enum: [...HSA_CATEGORIES] },
            patient: { type: "string" },
          },
        },
        max_tokens: 400,
      });
      const d = res?.data || {};
      setHsaForm((prev) => ({
        ...prev,
        merchant: d.merchant || prev.merchant,
        amount: typeof d.amount === "number" ? String(d.amount) : prev.amount,
        service_date:
          d.service_date && /^\d{4}-\d{2}-\d{2}/.test(d.service_date)
            ? d.service_date.slice(0, 10)
            : prev.service_date,
        category:
          d.category && (HSA_CATEGORIES as readonly string[]).includes(d.category)
            ? d.category
            : prev.category,
        patient: d.patient || prev.patient,
      }));
      setHsaFormStatus("Fields pre-filled from photo.");
    } catch (err) {
      setHsaFormStatus(err instanceof Error ? err.message : "Could not read receipt photo.");
    } finally {
      setHsaExtracting(false);
    }
  };

  const handleHsaSubmit = async (ev: React.FormEvent) => {
    ev.preventDefault();
    const hs = hsRef.current;
    if (!hs) return;
    setHsaSaving(true);
    setHsaFormStatus("Saving…");
    try {
      let blobPath = pendingHsaBlob;
      if (hsaFile && !blobPath) {
        if (hsaFile.size > MAX_FILE_BYTES) {
          setHsaFormStatus("File is too large (max 10 MB).");
          setHsaSaving(false);
          return;
        }
        const uploaded = await hs.blobs.upload(hsaFile);
        blobPath = uploaded.path;
      }

      const body: Record<string, unknown> = {
        merchant: hsaForm.merchant.trim(),
        amount: Number(hsaForm.amount),
        service_date: `${hsaForm.service_date}T12:00:00Z`,
        category: hsaForm.category,
        status: hsaForm.status,
      };
      if (hsaForm.person) body.person = hsaForm.person;
      if (hsaForm.patient.trim()) body.patient = hsaForm.patient.trim();
      if (hsaForm.notes.trim()) body.notes = hsaForm.notes.trim();
      if (blobPath) body.receipt_file = blobPath;

      const saved = editingHsaPath
        ? await hs.records.update<HsaReceipt>(editingHsaPath, body)
        : await hs.records.create<HsaReceipt>("hsa_receipts", body);

      setHsaRecords((prev) => {
        const exists = prev.some((r) => r.path === saved.path);
        return exists ? prev.map((r) => (r.path === saved.path ? saved : r)) : [saved, ...prev];
      });
      setHsaDialogOpen(false);
      toast.success(editingHsaPath ? "Updated HSA receipt" : "Added HSA receipt");
    } catch (err) {
      setHsaFormStatus(err instanceof Error ? err.message : "Could not save receipt.");
    } finally {
      setHsaSaving(false);
    }
  };

  const toggleHsaStatus = async (rec: HsaReceipt) => {
    const hs = hsRef.current;
    if (!hs) return;
    try {
      const next = rec.status === "Reimbursed" ? "Stored" : "Reimbursed";
      const updated = await hs.records.update<HsaReceipt>(rec.path, { status: next });
      setHsaRecords((prev) => prev.map((r) => (r.path === updated.path ? updated : r)));
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not update status.");
    }
  };

  const deleteHsa = async (rec: HsaReceipt) => {
    const hs = hsRef.current;
    if (!hs) return;
    try {
      await hs.records.delete(rec.path);
      setHsaRecords((prev) => prev.filter((r) => r.path !== rec.path));
      toast.success(`Deleted ${rec.merchant}`);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not delete receipt.");
    }
  };

  // Charitable Dialog handlers
  const openCharDialog = (rec?: CharitableReceipt) => {
    setEditingCharPath(rec ? rec.path : null);
    setPendingCharBlob(rec?.receipt_file || null);
    setCharFile(null);
    setCharFormStatus("");
    if (rec) {
      setCharForm({
        organization: rec.organization || "",
        organization_ein: rec.organization_ein || "",
        donation_date: fmtDate(rec.donation_date) || todayDateStr(),
        tax_year: typeof rec.tax_year === "number" ? String(rec.tax_year) : "",
        gift_type: rec.gift_type || "Cash",
        amount: typeof rec.amount === "number" ? String(rec.amount) : "",
        value_received: typeof rec.value_received === "number" ? String(rec.value_received) : "",
        source: rec.source || "Self",
        person: rec.person || "",
        status: rec.status || "Unclaimed",
        description_of_property: rec.description_of_property || "",
        goods_or_services: rec.goods_or_services || "",
        notes: rec.notes || "",
      });
    } else {
      setCharForm(emptyCharForm());
    }
    setCharDialogOpen(true);
  };

  const handleCharAiExtract = async () => {
    const hs = hsRef.current;
    if (!hs || !charFile) return;
    if (charFile.size > MAX_FILE_BYTES) {
      setCharFormStatus("File is too large (max 10 MB).");
      return;
    }
    setCharExtracting(true);
    setCharFormStatus("Reading acknowledgment with AI…");
    try {
      const caps = await hs.ai.capabilities();
      if (!caps.available || (caps.tiers && caps.tiers.vision === false)) {
        setCharFormStatus("Vision AI is not configured in Homestead Settings.");
        return;
      }
      const blob = await hs.blobs.upload(charFile);
      setPendingCharBlob(blob.path);
      const res = await hs.ai.extract<{
        organization?: string;
        organization_ein?: string;
        donation_date?: string;
        tax_year?: number;
        amount?: number;
        description_of_property?: string;
        goods_or_services?: string;
      }>({
        tier: "vision",
        blobs: [blob.path],
        system:
          "Extract charity organization, organization_ein, donation_date (YYYY-MM-DD), tax_year, amount (omit for unvalued goods), description_of_property, and goods_or_services verbatim from this charitable donation receipt.",
        prompt: "Read this charitable donation acknowledgment.",
        schema: {
          type: "object",
          properties: {
            organization: { type: "string" },
            organization_ein: { type: "string" },
            donation_date: { type: "string" },
            tax_year: { type: "number" },
            amount: { type: "number" },
            description_of_property: { type: "string" },
            goods_or_services: { type: "string" },
          },
        },
        max_tokens: 500,
      });
      const d = res?.data || {};
      setCharForm((prev) => ({
        ...prev,
        organization: d.organization || prev.organization,
        organization_ein: d.organization_ein || prev.organization_ein,
        donation_date:
          d.donation_date && /^\d{4}-\d{2}-\d{2}/.test(d.donation_date)
            ? d.donation_date.slice(0, 10)
            : prev.donation_date,
        tax_year: typeof d.tax_year === "number" ? String(d.tax_year) : prev.tax_year,
        amount: typeof d.amount === "number" && d.amount > 0 ? String(d.amount) : prev.amount,
        gift_type:
          typeof d.amount === "number" && d.amount > 0
            ? "Cash"
            : d.description_of_property
              ? "Goods"
              : prev.gift_type,
        description_of_property: d.description_of_property || prev.description_of_property,
        goods_or_services: d.goods_or_services || prev.goods_or_services,
      }));
      setCharFormStatus("Fields pre-filled from photo.");
    } catch (err) {
      setCharFormStatus(
        err instanceof Error ? err.message : "Could not read acknowledgment photo.",
      );
    } finally {
      setCharExtracting(false);
    }
  };

  const handleCharSubmit = async (ev: React.FormEvent) => {
    ev.preventDefault();
    const hs = hsRef.current;
    if (!hs) return;
    setCharSaving(true);
    setCharFormStatus("Saving…");
    try {
      let blobPath = pendingCharBlob;
      if (charFile && !blobPath) {
        if (charFile.size > MAX_FILE_BYTES) {
          setCharFormStatus("File is too large (max 10 MB).");
          setCharSaving(false);
          return;
        }
        const uploaded = await hs.blobs.upload(charFile);
        blobPath = uploaded.path;
      }

      const body: Record<string, unknown> = {
        organization: charForm.organization.trim(),
        donation_date: `${charForm.donation_date}T12:00:00Z`,
        gift_type: charForm.gift_type,
        source: charForm.source,
        status: charForm.status,
      };
      if (charForm.organization_ein.trim())
        body.organization_ein = charForm.organization_ein.trim();
      if (charForm.tax_year) body.tax_year = Number(charForm.tax_year);
      if (charForm.amount) body.amount = Number(charForm.amount);
      if (charForm.value_received) body.value_received = Number(charForm.value_received);
      if (charForm.person) body.person = charForm.person;
      if (charForm.description_of_property.trim())
        body.description_of_property = charForm.description_of_property.trim();
      if (charForm.goods_or_services.trim())
        body.goods_or_services = charForm.goods_or_services.trim();
      if (charForm.notes.trim()) body.notes = charForm.notes.trim();
      if (blobPath) body.receipt_file = blobPath;

      const saved = editingCharPath
        ? await hs.records.update<CharitableReceipt>(editingCharPath, body)
        : await hs.records.create<CharitableReceipt>("charitable_receipts", body);

      setCharRecords((prev) => {
        const exists = prev.some((r) => r.path === saved.path);
        return exists ? prev.map((r) => (r.path === saved.path ? saved : r)) : [saved, ...prev];
      });
      setCharDialogOpen(false);
      toast.success(editingCharPath ? "Updated charitable receipt" : "Added charitable receipt");
    } catch (err) {
      setCharFormStatus(err instanceof Error ? err.message : "Could not save receipt.");
    } finally {
      setCharSaving(false);
    }
  };

  const toggleCharStatus = async (rec: CharitableReceipt) => {
    const hs = hsRef.current;
    if (!hs) return;
    try {
      const next = rec.status === "Claimed" ? "Unclaimed" : "Claimed";
      const updated = await hs.records.update<CharitableReceipt>(rec.path, { status: next });
      setCharRecords((prev) => prev.map((r) => (r.path === updated.path ? updated : r)));
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not update status.");
    }
  };

  const deleteChar = async (rec: CharitableReceipt) => {
    const hs = hsRef.current;
    if (!hs) return;
    try {
      await hs.records.delete(rec.path);
      setCharRecords((prev) => prev.filter((r) => r.path !== rec.path));
      toast.success(`Deleted ${rec.organization}`);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not delete receipt.");
    }
  };

  return (
    <div className="min-h-screen bg-background">
      <Toaster position="bottom-right" />

      <main className="mx-auto max-w-4xl space-y-6 px-4 py-6 sm:px-6">
        {/* Header */}
        <header className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
          <div>
            <h1 className="text-2xl font-semibold tracking-tight text-foreground">Receipts</h1>
            <p className="text-sm text-muted-foreground">
              HSA medical reimbursement vault &amp; tax-year charitable donations
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            {hasDocumentsApp && (
              <Button
                variant="outline"
                size="sm"
                onClick={handleSyncDocuments}
                disabled={syncingDocs}
              >
                <RefreshCw className={cn("mr-1.5 size-4", syncingDocs && "animate-spin")} />
                {syncingDocs ? "Syncing…" : "Sync from Documents"}
              </Button>
            )}
            <Button
              size="sm"
              onClick={() => (activeTab === "charitable" ? openCharDialog() : openHsaDialog())}
            >
              <Plus className="mr-1.5 size-4" />
              {activeTab === "charitable" ? "Add charitable gift" : "Add HSA receipt"}
            </Button>
          </div>
        </header>

        {error && (
          <Alert variant="destructive">
            <AlertCircle className="size-4" />
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        <Tabs
          value={activeTab}
          onValueChange={(v) => setActiveTab(v === "charitable" ? "charitable" : "medical")}
          className="space-y-5"
        >
          <TabsList>
            <TabsTrigger value="medical" className="gap-1.5">
              <Stethoscope className="size-4" />
              Medical / HSA
            </TabsTrigger>
            <TabsTrigger value="charitable" className="gap-1.5">
              <HeartHandshake className="size-4" />
              Charitable
            </TabsTrigger>
          </TabsList>

          {/* Medical / HSA Tab */}
          <TabsContent value="medical" className="space-y-5">
            {loading ? (
              <div className="grid gap-3 sm:grid-cols-3">
                <Skeleton className="h-24 rounded-xl" />
                <Skeleton className="h-24 rounded-xl" />
                <Skeleton className="h-24 rounded-xl" />
              </div>
            ) : (
              <>
                <div className="grid gap-3 sm:grid-cols-3">
                  <Card>
                    <CardContent className="pt-5">
                      <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
                        Liquidatable (Stored)
                      </p>
                      <p className="mt-1 text-2xl font-semibold tabular-nums text-primary">
                        {fmtMoney(hsaStoredTotal)}
                      </p>
                    </CardContent>
                  </Card>
                  <Card>
                    <CardContent className="pt-5">
                      <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
                        Reimbursed
                      </p>
                      <p className="mt-1 text-2xl font-semibold tabular-nums text-foreground">
                        {fmtMoney(hsaReimbursedTotal)}
                      </p>
                    </CardContent>
                  </Card>
                  <Card>
                    <CardContent className="pt-5">
                      <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
                        Receipts
                      </p>
                      <p className="mt-1 text-2xl font-semibold tabular-nums text-foreground">
                        {hsaRecords.length}
                      </p>
                    </CardContent>
                  </Card>
                </div>

                {hsaCategoryBreakdown.length > 0 && (
                  <Card>
                    <CardHeader className="pb-3">
                      <CardTitle className="text-base">By category</CardTitle>
                    </CardHeader>
                    <CardContent>
                      <BreakdownBars entries={hsaCategoryBreakdown} />
                    </CardContent>
                  </Card>
                )}

                <Card>
                  <CardHeader className="pb-3">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <CardTitle className="text-base">Audit Vault</CardTitle>
                      <Badge variant="secondary" className="tabular-nums">
                        {fmtMoney(filteredHsaSum)} ({filteredHsa.length})
                      </Badge>
                    </div>
                  </CardHeader>
                  <CardContent>
                    <div className="grid gap-3 sm:grid-cols-3">
                      <div className="space-y-1.5">
                        <Label className="text-xs text-muted-foreground">Status</Label>
                        <Select
                          value={hsaStatusFilter || ALL_VALUE}
                          onValueChange={(v) => setHsaStatusFilter(v === ALL_VALUE ? "" : v)}
                        >
                          <SelectTrigger>
                            <SelectValue placeholder="All statuses" />
                          </SelectTrigger>
                          <SelectContent>
                            <SelectItem value={ALL_VALUE}>All statuses</SelectItem>
                            <SelectItem value="Stored">Stored</SelectItem>
                            <SelectItem value="Reimbursed">Reimbursed</SelectItem>
                          </SelectContent>
                        </Select>
                      </div>
                      <div className="space-y-1.5">
                        <Label className="text-xs text-muted-foreground">Category</Label>
                        <Select
                          value={hsaCategoryFilter || ALL_VALUE}
                          onValueChange={(v) => setHsaCategoryFilter(v === ALL_VALUE ? "" : v)}
                        >
                          <SelectTrigger>
                            <SelectValue placeholder="All categories" />
                          </SelectTrigger>
                          <SelectContent>
                            <SelectItem value={ALL_VALUE}>All categories</SelectItem>
                            {HSA_CATEGORIES.map((c) => (
                              <SelectItem key={c} value={c}>
                                {c}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      </div>
                      <div className="space-y-1.5">
                        <Label className="text-xs text-muted-foreground">Person</Label>
                        <Select
                          value={hsaPersonFilter || ALL_VALUE}
                          onValueChange={(v) => setHsaPersonFilter(v === ALL_VALUE ? "" : v)}
                        >
                          <SelectTrigger>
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

                {filteredHsa.length === 0 ? (
                  <EmptyState
                    icon={<Stethoscope className="size-6 text-muted-foreground" />}
                    title="No HSA receipts yet"
                    detail="Add one above or upload a medical receipt in Documents to start building your audit vault."
                    action={
                      <Button size="sm" onClick={() => openHsaDialog()}>
                        <Plus className="mr-1.5 size-4" />
                        Add HSA receipt
                      </Button>
                    }
                  />
                ) : (
                  <Card className="divide-y divide-border overflow-hidden">
                    {filteredHsa.map((rec) => {
                      const who = rec.person ? personName(rec.person) : rec.patient;
                      return (
                        <div
                          key={rec.path}
                          className="flex flex-col gap-3 p-4 transition-colors hover:bg-muted/40 sm:flex-row sm:items-center sm:justify-between"
                        >
                          <div className="min-w-0 flex-1 space-y-1">
                            <div className="flex flex-wrap items-center gap-2">
                              <span className="font-semibold text-foreground">
                                {rec.merchant} —{" "}
                                <span className="tabular-nums">{fmtMoney(rec.amount)}</span>
                              </span>
                              <Badge variant="secondary">{rec.category || "Medical"}</Badge>
                              <Badge
                                variant={rec.status === "Reimbursed" ? "outline" : "default"}
                                className={cn(
                                  rec.status !== "Reimbursed" &&
                                    "bg-accent text-accent-foreground hover:bg-accent",
                                )}
                              >
                                {rec.status || "Stored"}
                              </Badge>
                              {rec.source_document && (
                                <Badge className="border-transparent bg-ok-soft text-ok-ink hover:bg-ok-soft">
                                  From Documents
                                </Badge>
                              )}
                            </div>
                            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
                              <span>{fmtDate(rec.service_date)}</span>
                              {who && <span>{who}</span>}
                              {rec.notes && <span className="truncate">{rec.notes}</span>}
                            </div>
                          </div>
                          <div className="flex flex-wrap items-center gap-1.5">
                            <Button
                              variant="outline"
                              size="sm"
                              onClick={() => toggleHsaStatus(rec)}
                            >
                              <CheckCircle2 className="mr-1 size-3.5" />
                              {rec.status === "Reimbursed" ? "Mark stored" : "Mark reimbursed"}
                            </Button>
                            {rec.receipt_file && (
                              <Button
                                variant="outline"
                                size="sm"
                                onClick={() =>
                                  downloadBlob(rec.receipt_file!, `${rec.merchant}-receipt`)
                                }
                              >
                                <Download className="mr-1 size-3.5" />
                                File
                              </Button>
                            )}
                            <Button
                              variant="ghost"
                              size="icon"
                              className="size-8"
                              aria-label="Edit receipt"
                              onClick={() => openHsaDialog(rec)}
                            >
                              <Pencil className="size-4" />
                            </Button>
                            <Button
                              variant="ghost"
                              size="icon"
                              className="size-8 text-destructive hover:bg-danger-soft hover:text-destructive"
                              aria-label="Delete receipt"
                              onClick={() => deleteHsa(rec)}
                            >
                              <Trash2 className="size-4" />
                            </Button>
                          </div>
                        </div>
                      );
                    })}
                  </Card>
                )}
              </>
            )}
          </TabsContent>

          {/* Charitable Tab */}
          <TabsContent value="charitable" className="space-y-5">
            {loading ? (
              <div className="grid gap-3 sm:grid-cols-3">
                <Skeleton className="h-24 rounded-xl" />
                <Skeleton className="h-24 rounded-xl" />
                <Skeleton className="h-24 rounded-xl" />
              </div>
            ) : (
              <>
                <div className="flex flex-wrap items-end gap-3">
                  <div className="w-36 space-y-1.5">
                    <Label className="text-xs text-muted-foreground">Tax year</Label>
                    <Select
                      value={String(activeCharYear)}
                      onValueChange={(v) => setSelectedCharYear(Number(v))}
                    >
                      <SelectTrigger>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {charYears.map((y) => (
                          <SelectItem key={y} value={String(y)}>
                            {y}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                  <div className="w-44 space-y-1.5">
                    <Label className="text-xs text-muted-foreground">Status</Label>
                    <Select
                      value={charStatusFilter || ALL_VALUE}
                      onValueChange={(v) => setCharStatusFilter(v === ALL_VALUE ? "" : v)}
                    >
                      <SelectTrigger>
                        <SelectValue placeholder="All statuses" />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value={ALL_VALUE}>All statuses</SelectItem>
                        <SelectItem value="Unclaimed">Unclaimed</SelectItem>
                        <SelectItem value="Claimed">Claimed</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                </div>

                <div className="grid gap-3 sm:grid-cols-3">
                  <Card>
                    <CardContent className="pt-5">
                      <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
                        Deductible (Self)
                      </p>
                      <p className="mt-1 text-2xl font-semibold tabular-nums text-primary">
                        {fmtMoney(charDeductibleTotal)}
                      </p>
                    </CardContent>
                  </Card>
                  <Card>
                    <CardContent className="pt-5">
                      <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
                        DAF Grants (Non-deductible)
                      </p>
                      <p className="mt-1 text-2xl font-semibold tabular-nums text-foreground">
                        {fmtMoney(charDafTotal)}
                      </p>
                    </CardContent>
                  </Card>
                  <Card>
                    <CardContent className="pt-5">
                      <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
                        Needs Attention
                      </p>
                      <p
                        className={cn(
                          "mt-1 text-2xl font-semibold tabular-nums",
                          charAttentionCount > 0 ? "text-warn-ink" : "text-foreground",
                        )}
                      >
                        {charAttentionCount}
                      </p>
                    </CardContent>
                  </Card>
                </div>

                {charOrgBreakdown.length > 0 && (
                  <Card>
                    <CardHeader className="pb-3">
                      <CardTitle className="text-base">By organization</CardTitle>
                    </CardHeader>
                    <CardContent>
                      <BreakdownBars entries={charOrgBreakdown} />
                    </CardContent>
                  </Card>
                )}

                {populatedCharYears.length > 0 && (
                  <Card>
                    <CardHeader className="pb-3">
                      <CardTitle className="text-base">By year</CardTitle>
                    </CardHeader>
                    <CardContent className="px-0 pb-2">
                      <Table>
                        <TableHeader>
                          <TableRow>
                            <TableHead className="pl-6">Year</TableHead>
                            <TableHead>Receipts</TableHead>
                            <TableHead>Cash</TableHead>
                            <TableHead>Non-cash</TableHead>
                            <TableHead className="pr-6 text-right">Deductible</TableHead>
                          </TableRow>
                        </TableHeader>
                        <TableBody>
                          {populatedCharYears.map((row) => {
                            const selected = row.year === activeCharYear;
                            return (
                              <TableRow
                                key={row.year}
                                onClick={() => setSelectedCharYear(row.year)}
                                className={cn(
                                  "cursor-pointer",
                                  selected && "bg-accent/70 font-semibold hover:bg-accent",
                                )}
                              >
                                <TableCell className="pl-6 tabular-nums">{row.year}</TableCell>
                                <TableCell className="tabular-nums">{row.count}</TableCell>
                                <TableCell className="tabular-nums">
                                  {fmtMoney(row.cash)}
                                </TableCell>
                                <TableCell className="tabular-nums">
                                  {fmtMoney(row.nonCash)}
                                </TableCell>
                                <TableCell className="pr-6 text-right tabular-nums">
                                  {fmtMoney(row.deductible)}
                                </TableCell>
                              </TableRow>
                            );
                          })}
                        </TableBody>
                      </Table>
                    </CardContent>
                  </Card>
                )}

                {filteredChar.length === 0 ? (
                  <EmptyState
                    icon={<HeartHandshake className="size-6 text-muted-foreground" />}
                    title={`No charitable receipts for ${activeCharYear}`}
                    detail="Log cash or non-cash donations to track tax-deductible totals and IRS substantiation."
                    action={
                      <Button size="sm" onClick={() => openCharDialog()}>
                        <Plus className="mr-1.5 size-4" />
                        Add charitable gift
                      </Button>
                    }
                  />
                ) : (
                  <Card className="divide-y divide-border overflow-hidden">
                    {filteredChar.map((rec) => {
                      const unvalued = needsValue(rec);
                      const missingSub = missingSubstantiation(rec);
                      return (
                        <div
                          key={rec.path}
                          className="flex flex-col gap-3 p-4 transition-colors hover:bg-muted/40 sm:flex-row sm:items-center sm:justify-between"
                        >
                          <div className="min-w-0 flex-1 space-y-1">
                            <div className="flex flex-wrap items-center gap-2">
                              <span className="font-semibold text-foreground">
                                {rec.organization} —{" "}
                                <span className="tabular-nums">
                                  {unvalued ? "Needs a value" : fmtMoney(rec.amount)}
                                </span>
                              </span>
                              <Badge variant="secondary">
                                {rec.source === "DAF" ? `${rec.gift_type} · DAF` : rec.gift_type}
                              </Badge>
                              {unvalued && (
                                <Badge className="border-transparent bg-warn-soft text-warn-ink hover:bg-warn-soft">
                                  Needs a value
                                </Badge>
                              )}
                              {missingSub && (
                                <Badge className="border-transparent bg-warn-soft text-warn-ink hover:bg-warn-soft">
                                  Missing acknowledgment ($250+)
                                </Badge>
                              )}
                              {rec.source_document && (
                                <Badge className="border-transparent bg-ok-soft text-ok-ink hover:bg-ok-soft">
                                  From Documents
                                </Badge>
                              )}
                            </div>
                            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
                              <span>{fmtDate(rec.donation_date)}</span>
                              {rec.organization_ein && <span>EIN {rec.organization_ein}</span>}
                              {rec.description_of_property && (
                                <span>{rec.description_of_property}</span>
                              )}
                              {typeof rec.value_received === "number" && rec.value_received > 0 && (
                                <span>
                                  Deductible: {fmtMoney(deductibleAmount(rec))} (less{" "}
                                  {fmtMoney(rec.value_received)} received)
                                </span>
                              )}
                            </div>
                          </div>
                          <div className="flex flex-wrap items-center gap-1.5">
                            <Button
                              variant="outline"
                              size="sm"
                              onClick={() => toggleCharStatus(rec)}
                            >
                              <CheckCircle2 className="mr-1 size-3.5" />
                              {rec.status === "Claimed" ? "Mark unclaimed" : "Mark claimed"}
                            </Button>
                            {rec.receipt_file && (
                              <Button
                                variant="outline"
                                size="sm"
                                onClick={() =>
                                  downloadBlob(rec.receipt_file!, `${rec.organization}-receipt`)
                                }
                              >
                                <Download className="mr-1 size-3.5" />
                                File
                              </Button>
                            )}
                            <Button
                              variant="ghost"
                              size="icon"
                              className="size-8"
                              aria-label="Edit charitable receipt"
                              onClick={() => openCharDialog(rec)}
                            >
                              <Pencil className="size-4" />
                            </Button>
                            <Button
                              variant="ghost"
                              size="icon"
                              className="size-8 text-destructive hover:bg-danger-soft hover:text-destructive"
                              aria-label="Delete charitable receipt"
                              onClick={() => deleteChar(rec)}
                            >
                              <Trash2 className="size-4" />
                            </Button>
                          </div>
                        </div>
                      );
                    })}
                  </Card>
                )}
              </>
            )}
          </TabsContent>
        </Tabs>
      </main>

      {/* HSA Add/Edit Dialog */}
      <Dialog open={hsaDialogOpen} onOpenChange={setHsaDialogOpen}>
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>{editingHsaPath ? "Edit HSA Receipt" : "Add HSA Receipt"}</DialogTitle>
          </DialogHeader>
          <form onSubmit={handleHsaSubmit} className="space-y-4">
            <div className="space-y-2 rounded-lg border border-dashed border-border bg-muted/40 p-3">
              <Label htmlFor="hsa-file" className="flex items-center gap-1.5 text-xs font-medium">
                <Upload className="size-3.5" />
                Receipt photo or PDF (optional)
              </Label>
              <Input
                id="hsa-file"
                type="file"
                accept="image/*,application/pdf"
                onChange={(ev) => setHsaFile(ev.target.files?.[0] || null)}
              />
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  type="button"
                  variant="secondary"
                  size="sm"
                  disabled={!hsaFile || hsaExtracting}
                  onClick={handleHsaAiExtract}
                >
                  <Sparkles className="mr-1.5 size-3.5" />
                  {hsaExtracting ? "Reading…" : "Read from photo with AI"}
                </Button>
                {hsaFormStatus && (
                  <span className="text-xs text-muted-foreground" role="status">
                    {hsaFormStatus}
                  </span>
                )}
              </div>
            </div>

            <div className="grid gap-3 sm:grid-cols-3">
              <div className="space-y-1.5 sm:col-span-2">
                <Label htmlFor="hsa-merchant">Provider / Merchant *</Label>
                <Input
                  id="hsa-merchant"
                  placeholder="e.g. CVS Pharmacy, Valley Dental"
                  required
                  value={hsaForm.merchant}
                  onChange={(e) => setHsaForm((f) => ({ ...f, merchant: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="hsa-amount">Amount ($) *</Label>
                <Input
                  id="hsa-amount"
                  type="number"
                  step="0.01"
                  min="0"
                  required
                  value={hsaForm.amount}
                  onChange={(e) => setHsaForm((f) => ({ ...f, amount: e.target.value }))}
                />
              </div>
            </div>

            <div className="grid gap-3 sm:grid-cols-3">
              <div className="space-y-1.5">
                <Label htmlFor="hsa-date">Service date *</Label>
                <Input
                  id="hsa-date"
                  type="date"
                  required
                  value={hsaForm.service_date}
                  onChange={(e) => setHsaForm((f) => ({ ...f, service_date: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label>Category *</Label>
                <Select
                  value={hsaForm.category}
                  onValueChange={(v) =>
                    setHsaForm((f) => ({ ...f, category: v as HsaReceipt["category"] }))
                  }
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {HSA_CATEGORIES.map((c) => (
                      <SelectItem key={c} value={c}>
                        {c}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              <div className="space-y-1.5">
                <Label>Status</Label>
                <Select
                  value={hsaForm.status}
                  onValueChange={(v) =>
                    setHsaForm((f) => ({ ...f, status: v as HsaReceipt["status"] }))
                  }
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="Stored">Stored</SelectItem>
                    <SelectItem value="Reimbursed">Reimbursed</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            </div>

            <div className="grid gap-3 sm:grid-cols-2">
              <div className="space-y-1.5">
                <Label>Person</Label>
                <Select
                  value={hsaForm.person || NONE_VALUE}
                  onValueChange={(v) =>
                    setHsaForm((f) => ({ ...f, person: v === NONE_VALUE ? "" : v }))
                  }
                >
                  <SelectTrigger>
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
              <div className="space-y-1.5">
                <Label htmlFor="hsa-patient">Patient name (printed)</Label>
                <Input
                  id="hsa-patient"
                  placeholder="Optional"
                  value={hsaForm.patient}
                  onChange={(e) => setHsaForm((f) => ({ ...f, patient: e.target.value }))}
                />
              </div>
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="hsa-notes">Notes</Label>
              <Textarea
                id="hsa-notes"
                rows={2}
                value={hsaForm.notes}
                onChange={(e) => setHsaForm((f) => ({ ...f, notes: e.target.value }))}
              />
            </div>

            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setHsaDialogOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" disabled={hsaSaving}>
                {hsaSaving ? "Saving…" : "Save"}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Charitable Add/Edit Dialog */}
      <Dialog open={charDialogOpen} onOpenChange={setCharDialogOpen}>
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>
              {editingCharPath ? "Edit Charitable Receipt" : "Add Charitable Receipt"}
            </DialogTitle>
          </DialogHeader>
          <form onSubmit={handleCharSubmit} className="space-y-4">
            <div className="space-y-2 rounded-lg border border-dashed border-border bg-muted/40 p-3">
              <Label htmlFor="char-file" className="flex items-center gap-1.5 text-xs font-medium">
                <FileText className="size-3.5" />
                Acknowledgment photo or PDF (optional)
              </Label>
              <Input
                id="char-file"
                type="file"
                accept="image/*,application/pdf"
                onChange={(ev) => setCharFile(ev.target.files?.[0] || null)}
              />
              <div className="flex flex-wrap items-center gap-2">
                <Button
                  type="button"
                  variant="secondary"
                  size="sm"
                  disabled={!charFile || charExtracting}
                  onClick={handleCharAiExtract}
                >
                  <Sparkles className="mr-1.5 size-3.5" />
                  {charExtracting ? "Reading…" : "Read from photo with AI"}
                </Button>
                {charFormStatus && (
                  <span className="text-xs text-muted-foreground" role="status">
                    {charFormStatus}
                  </span>
                )}
              </div>
            </div>

            <div className="grid gap-3 sm:grid-cols-3">
              <div className="space-y-1.5 sm:col-span-2">
                <Label htmlFor="char-org">Organization *</Label>
                <Input
                  id="char-org"
                  placeholder="e.g. Red Cross, Local Food Bank"
                  required
                  value={charForm.organization}
                  onChange={(e) => setCharForm((f) => ({ ...f, organization: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="char-ein">EIN</Label>
                <Input
                  id="char-ein"
                  placeholder="XX-XXXXXXX"
                  value={charForm.organization_ein}
                  onChange={(e) =>
                    setCharForm((f) => ({ ...f, organization_ein: e.target.value }))
                  }
                />
              </div>
            </div>

            <div className="grid gap-3 sm:grid-cols-3">
              <div className="space-y-1.5">
                <Label htmlFor="char-date">Donation date *</Label>
                <Input
                  id="char-date"
                  type="date"
                  required
                  value={charForm.donation_date}
                  onChange={(e) => setCharForm((f) => ({ ...f, donation_date: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="char-tax-year">Tax year</Label>
                <Input
                  id="char-tax-year"
                  type="number"
                  min={1900}
                  max={2999}
                  placeholder="Auto"
                  value={charForm.tax_year}
                  onChange={(e) => setCharForm((f) => ({ ...f, tax_year: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label>Gift type</Label>
                <Select
                  value={charForm.gift_type}
                  onValueChange={(v) =>
                    setCharForm((f) => ({
                      ...f,
                      gift_type: v as CharitableReceipt["gift_type"],
                    }))
                  }
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {GIFT_TYPES.map((g) => (
                      <SelectItem key={g} value={g}>
                        {g}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </div>

            <div className="grid gap-3 sm:grid-cols-3">
              <div className="space-y-1.5">
                <Label htmlFor="char-amount">Amount ($)</Label>
                <Input
                  id="char-amount"
                  type="number"
                  step="0.01"
                  min="0"
                  placeholder="Blank if unvalued"
                  value={charForm.amount}
                  onChange={(e) => setCharForm((f) => ({ ...f, amount: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="char-value-received">Value received ($)</Label>
                <Input
                  id="char-value-received"
                  type="number"
                  step="0.01"
                  min="0"
                  placeholder="0.00"
                  value={charForm.value_received}
                  onChange={(e) =>
                    setCharForm((f) => ({ ...f, value_received: e.target.value }))
                  }
                />
              </div>
              <div className="space-y-1.5">
                <Label>Source</Label>
                <Select
                  value={charForm.source}
                  onValueChange={(v) =>
                    setCharForm((f) => ({ ...f, source: v as CharitableReceipt["source"] }))
                  }
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="Self">Self</SelectItem>
                    <SelectItem value="DAF">DAF</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            </div>

            <div className="grid gap-3 sm:grid-cols-2">
              <div className="space-y-1.5">
                <Label>Person</Label>
                <Select
                  value={charForm.person || NONE_VALUE}
                  onValueChange={(v) =>
                    setCharForm((f) => ({ ...f, person: v === NONE_VALUE ? "" : v }))
                  }
                >
                  <SelectTrigger>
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
              <div className="space-y-1.5">
                <Label>Status</Label>
                <Select
                  value={charForm.status}
                  onValueChange={(v) =>
                    setCharForm((f) => ({ ...f, status: v as CharitableReceipt["status"] }))
                  }
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="Unclaimed">Unclaimed</SelectItem>
                    <SelectItem value="Claimed">Claimed</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="char-property">Description of donated property (for Goods)</Label>
              <Input
                id="char-property"
                placeholder="e.g. 3 bags of clothing"
                value={charForm.description_of_property}
                onChange={(e) =>
                  setCharForm((f) => ({ ...f, description_of_property: e.target.value }))
                }
              />
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="char-gors">Goods or services statement (for $250+ gifts)</Label>
              <Input
                id="char-gors"
                placeholder="e.g. No goods or services were provided in exchange"
                value={charForm.goods_or_services}
                onChange={(e) =>
                  setCharForm((f) => ({ ...f, goods_or_services: e.target.value }))
                }
              />
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="char-notes">Notes</Label>
              <Textarea
                id="char-notes"
                rows={2}
                value={charForm.notes}
                onChange={(e) => setCharForm((f) => ({ ...f, notes: e.target.value }))}
              />
            </div>

            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setCharDialogOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" disabled={charSaving}>
                {charSaving ? "Saving…" : "Save"}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </div>
  );
}

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  Cake,
  Copy,
  Download,
  Home,
  Link2,
  Mail,
  MapPin,
  MoreHorizontal,
  Pencil,
  Phone,
  Plus,
  Search,
  Star,
  Trash2,
  Upload,
  UserCheck,
  Users,
  Wifi,
} from "lucide-react";
import { toast } from "@homestead/ui";
import { connect as connectHomestead } from "@homestead/sdk";
import { cn } from "@homestead/ui";
import { Alert, AlertDescription } from "@homestead/ui";
import { Avatar, AvatarFallback } from "@homestead/ui";
import { Badge } from "@homestead/ui";
import { Button } from "@homestead/ui";
import { Card, CardContent } from "@homestead/ui";
import { Checkbox } from "@homestead/ui";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@homestead/ui";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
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
import { Separator } from "@homestead/ui";
import { Skeleton } from "@homestead/ui";
import { Toaster } from "@homestead/ui";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@homestead/ui";
import { Textarea } from "@homestead/ui";
import { EmptyState } from "@homestead/ui";
import { type CsvRow, downloadCsv, parseCsv } from "./csv";
import {
  type Contact,
  type HomesteadAccount,
  type Household,
  type PageClient,
  type PersonRelationship,
  formatAddress,
  initialsFor,
} from "./types";

const NONE_VALUE = "__none__";

interface PersonFormState {
  name: string;
  aliases: string;
  email: string;
  phone: string;
  birthday: string;
  account: string;
  notes: string;
  favorite: boolean;
}

interface HouseholdFormState {
  name: string;
  members: string[];
  line1: string;
  line2: string;
  city: string;
  state: string;
  postal_code: string;
  country: string;
  wifi_network: string;
}

function emptyPersonForm(): PersonFormState {
  return {
    name: "",
    aliases: "",
    email: "",
    phone: "",
    birthday: "",
    account: "",
    notes: "",
    favorite: false,
  };
}

function emptyHouseholdForm(): HouseholdFormState {
  return {
    name: "",
    members: [],
    line1: "",
    line2: "",
    city: "",
    state: "",
    postal_code: "",
    country: "",
    wifi_network: "",
  };
}

export function App() {
  const hsRef = useRef<PageClient | null>(null);

  const [loading, setLoading] = useState(true);
  const [liveOnline, setLiveOnline] = useState(true);
  const [error, setError] = useState("");

  const [contacts, setContacts] = useState<Contact[]>([]);
  const [households, setHouseholds] = useState<Household[]>([]);
  const [relationships, setRelationships] = useState<PersonRelationship[]>([]);
  const [accounts, setAccounts] = useState<HomesteadAccount[]>([]);

  const [activeTab, setActiveTab] = useState<"people" | "households">("people");
  const [favoritesOnly, setFavoritesOnly] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");

  // Person dialog
  const [personDialogOpen, setPersonDialogOpen] = useState(false);
  const [editingContactPath, setEditingContactPath] = useState<string | null>(null);
  const [personForm, setPersonForm] = useState<PersonFormState>(emptyPersonForm);
  const [personFormError, setPersonFormError] = useState("");
  const [personSaving, setPersonSaving] = useState(false);

  // Detail dialog
  const [viewingContactPath, setViewingContactPath] = useState<string | null>(null);
  const [relKind, setRelKind] = useState<"partner" | "parent" | "child" | "sibling">("partner");
  const [relOther, setRelOther] = useState<string>("");

  // Household dialog
  const [householdDialogOpen, setHouseholdDialogOpen] = useState(false);
  const [editingHouseholdPath, setEditingHouseholdPath] = useState<string | null>(null);
  const [householdForm, setHouseholdForm] = useState<HouseholdFormState>(emptyHouseholdForm);
  const [householdFormError, setHouseholdFormError] = useState("");
  const [householdSaving, setHouseholdSaving] = useState(false);

  // Import CSV dialog
  const [importDialogOpen, setImportDialogOpen] = useState(false);
  const [pendingImportRows, setPendingImportRows] = useState<CsvRow[]>([]);
  const [importSummary, setImportSummary] = useState("");
  const [importing, setImporting] = useState(false);

  // Export CSV dialog
  const [exportDialogOpen, setExportDialogOpen] = useState(false);
  const [exportCombine, setExportCombine] = useState(false);

  const contactsByPath = useMemo(() => {
    const map = new Map<string, Contact>();
    for (const c of contacts) map.set(c.path, c);
    return map;
  }, [contacts]);

  const accountsByPath = useMemo(() => {
    const map = new Map<string, HomesteadAccount>();
    for (const a of accounts) map.set(a.path, a);
    return map;
  }, [accounts]);

  const householdsForContact = useCallback(
    (contactPath: string) =>
      households.filter((h) => Array.isArray(h.members) && h.members.includes(contactPath)),
    [households],
  );

  const relationshipsForContact = useCallback(
    (contactPath: string) => {
      const out: { rel: PersonRelationship; label: string; other: Contact }[] = [];
      for (const r of relationships) {
        if (r.person_a === contactPath) {
          const other = contactsByPath.get(r.person_b);
          if (!other) continue;
          const label =
            r.kind === "parent" ? "Child" : r.kind === "partner" ? "Partner" : "Sibling";
          out.push({ rel: r, label, other });
        } else if (r.person_b === contactPath) {
          const other = contactsByPath.get(r.person_a);
          if (!other) continue;
          const label =
            r.kind === "parent" ? "Parent" : r.kind === "partner" ? "Partner" : "Sibling";
          out.push({ rel: r, label, other });
        }
      }
      return out;
    },
    [relationships, contactsByPath],
  );

  const refresh = useCallback(async (client?: PageClient | null) => {
    const hs = client || hsRef.current;
    if (!hs) return;
    const [cList, hList, rList, aList] = await Promise.all([
      hs.records.listAll<Contact>("contacts"),
      hs.records.listAll<Household>("households"),
      hs.records.listAll<PersonRelationship>("person_relationships"),
      hs.records.listAll<HomesteadAccount>("people").catch(() => []),
    ]);
    setContacts(cList);
    setHouseholds(hList);
    setRelationships(rList);
    setAccounts(aList);
  }, []);

  useEffect(() => {
    let stopWatch: (() => void) | null = null;
    let cancelled = false;

    async function init() {
      try {
        const hs = (await connectHomestead()) as unknown as PageClient;
        if (cancelled) return;
        hsRef.current = hs;
        await refresh(hs);
        if (cancelled) return;
        setLiveOnline(true);
        stopWatch = hs.records.watch("*", () => {
          refresh(hs).catch(() => {});
        });
      } catch (err) {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : "Could not connect to Homestead");
          setLiveOnline(false);
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    }

    init();
    return () => {
      cancelled = true;
      stopWatch?.();
    };
  }, [refresh]);

  const matchesSearch = useCallback(
    (haystack: string) => {
      const q = searchQuery.trim().toLowerCase();
      if (!q) return true;
      return haystack.toLowerCase().includes(q);
    },
    [searchQuery],
  );

  const filteredContacts = useMemo(() => {
    return contacts
      .filter((c) => !favoritesOnly || Boolean(c.favorite))
      .filter((c) => {
        const hhText = householdsForContact(c.path)
          .map((h) => [h.name, h.city, h.state].filter(Boolean).join(" "))
          .join(" ");
        const blob = [
          c.name,
          ...(Array.isArray(c.aliases) ? c.aliases : []),
          c.email,
          c.phone,
          c.notes,
          hhText,
        ]
          .filter(Boolean)
          .join(" ");
        return matchesSearch(blob);
      })
      .sort((a, b) => {
        const favDiff = Number(Boolean(b.favorite)) - Number(Boolean(a.favorite));
        if (favDiff !== 0) return favDiff;
        return (a.name || "").localeCompare(b.name || "");
      });
  }, [contacts, favoritesOnly, householdsForContact, matchesSearch]);

  const filteredHouseholds = useMemo(() => {
    return households
      .filter((h) => {
        const memberNames = (h.members || [])
          .map((p) => contactsByPath.get(p)?.name)
          .filter(Boolean)
          .join(" ");
        const blob = [h.name, h.line1, h.city, h.state, h.postal_code, h.wifi_network, memberNames]
          .filter(Boolean)
          .join(" ");
        return matchesSearch(blob);
      })
      .sort((a, b) => (a.name || "").localeCompare(b.name || ""));
  }, [households, contactsByPath, matchesSearch]);

  const sortedContacts = useMemo(
    () => [...contacts].sort((a, b) => (a.name || "").localeCompare(b.name || "")),
    [contacts],
  );

  const viewingContact = viewingContactPath ? contactsByPath.get(viewingContactPath) || null : null;

  const relCandidates = useMemo(() => {
    if (!viewingContactPath) return [];
    return sortedContacts.filter((other) => other.path !== viewingContactPath);
  }, [sortedContacts, viewingContactPath]);

  useEffect(() => {
    if (relCandidates.length > 0 && !relCandidates.some((c) => c.path === relOther)) {
      setRelOther(relCandidates[0].path);
    } else if (relCandidates.length === 0) {
      setRelOther("");
    }
  }, [relCandidates, relOther]);

  const countLabel =
    activeTab === "people"
      ? `${filteredContacts.length} ${filteredContacts.length === 1 ? "person" : "people"}`
      : `${filteredHouseholds.length} ${filteredHouseholds.length === 1 ? "household" : "households"}`;

  // Actions
  const toggleFavorite = async (c: Contact, ev?: React.MouseEvent) => {
    ev?.stopPropagation();
    const hs = hsRef.current;
    if (!hs) return;
    try {
      await hs.records.update(c.path, { favorite: !c.favorite });
      await refresh(hs);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not update favorite.");
    }
  };

  const openPersonDialog = (path: string | null = null) => {
    setEditingContactPath(path);
    const existing = path ? contactsByPath.get(path) || null : null;
    setPersonFormError("");
    if (existing) {
      setPersonForm({
        name: existing.name || "",
        aliases: Array.isArray(existing.aliases) ? existing.aliases.join(", ") : "",
        email: existing.email || "",
        phone: existing.phone || "",
        birthday: existing.birthday || "",
        account: existing.account || "",
        notes: existing.notes || "",
        favorite: Boolean(existing.favorite),
      });
    } else {
      setPersonForm(emptyPersonForm());
    }
    setPersonDialogOpen(true);
  };

  const handlePersonSubmit = async (ev: React.FormEvent) => {
    ev.preventDefault();
    const hs = hsRef.current;
    if (!hs) return;
    const name = personForm.name.trim();
    if (!name) return;

    const aliases = personForm.aliases
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);

    const body: Record<string, unknown> = {
      name,
      aliases,
      favorite: personForm.favorite,
      email: personForm.email.trim() || null,
      phone: personForm.phone.trim() || null,
      birthday: personForm.birthday.trim() || null,
      notes: personForm.notes.trim() || null,
      account: personForm.account || null,
    };

    setPersonSaving(true);
    setPersonFormError("");
    try {
      if (body.account) {
        const prev = contacts.find(
          (c) => c.account === body.account && c.path !== editingContactPath,
        );
        if (prev) {
          await hs.records.update(prev.path, { account: null });
        }
      }
      if (editingContactPath) {
        await hs.records.update(editingContactPath, body);
        toast.success("Person updated");
      } else {
        const clean: Record<string, unknown> = {};
        for (const [k, v] of Object.entries(body)) {
          if (v !== null) clean[k] = v;
        }
        await hs.records.create("contacts", clean);
        toast.success("Person added");
      }
      setPersonDialogOpen(false);
      await refresh(hs);
    } catch (err) {
      setPersonFormError(err instanceof Error ? err.message : "Could not save person.");
    } finally {
      setPersonSaving(false);
    }
  };

  const handleDeleteContact = async (c: Contact) => {
    const hs = hsRef.current;
    if (!hs) return;
    try {
      const toDelete = relationships.filter(
        (r) => r.person_a === c.path || r.person_b === c.path,
      );
      for (const r of toDelete) {
        await hs.records.delete(r.path);
      }
      for (const h of householdsForContact(c.path)) {
        const nextMembers = (h.members || []).filter((m) => m !== c.path);
        await hs.records.update(h.path, { members: nextMembers });
      }
      await hs.records.delete(c.path);
      setViewingContactPath(null);
      toast.success(`Deleted ${c.name}`);
      await refresh(hs);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not delete person.");
    }
  };

  const handleAddRelationship = async (ev: React.FormEvent) => {
    ev.preventDefault();
    const hs = hsRef.current;
    if (!hs || !viewingContactPath || !relOther || relOther === viewingContactPath) return;
    const payload =
      relKind === "child"
        ? { person_a: relOther, person_b: viewingContactPath, kind: "parent" }
        : { person_a: viewingContactPath, person_b: relOther, kind: relKind };
    try {
      await hs.records.create("person_relationships", payload);
      await refresh(hs);
      toast.success("Relationship added");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not add relationship.");
    }
  };

  const handleRemoveRelationship = async (relPath: string) => {
    const hs = hsRef.current;
    if (!hs) return;
    try {
      await hs.records.delete(relPath);
      await refresh(hs);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not remove relationship.");
    }
  };

  const openHouseholdDialog = (path: string | null = null) => {
    setEditingHouseholdPath(path);
    const existing = path ? households.find((h) => h.path === path) || null : null;
    setHouseholdFormError("");
    if (existing) {
      setHouseholdForm({
        name: existing.name || "",
        members: Array.isArray(existing.members) ? [...existing.members] : [],
        line1: existing.line1 || "",
        line2: existing.line2 || "",
        city: existing.city || "",
        state: existing.state || "",
        postal_code: existing.postal_code || "",
        country: existing.country || "",
        wifi_network: existing.wifi_network || "",
      });
    } else {
      setHouseholdForm(emptyHouseholdForm());
    }
    setHouseholdDialogOpen(true);
  };

  const toggleHouseholdMember = (contactPath: string) => {
    setHouseholdForm((prev) => {
      const exists = prev.members.includes(contactPath);
      return {
        ...prev,
        members: exists
          ? prev.members.filter((m) => m !== contactPath)
          : [...prev.members, contactPath],
      };
    });
  };

  const handleHouseholdSubmit = async (ev: React.FormEvent) => {
    ev.preventDefault();
    const hs = hsRef.current;
    if (!hs) return;
    const name = householdForm.name.trim();
    if (!name) return;

    const body: Record<string, unknown> = {
      name,
      members: householdForm.members,
      line1: householdForm.line1.trim() || null,
      line2: householdForm.line2.trim() || null,
      city: householdForm.city.trim() || null,
      state: householdForm.state.trim() || null,
      postal_code: householdForm.postal_code.trim() || null,
      country: householdForm.country.trim() || null,
      wifi_network: householdForm.wifi_network.trim() || null,
    };

    setHouseholdSaving(true);
    setHouseholdFormError("");
    try {
      if (editingHouseholdPath) {
        await hs.records.update(editingHouseholdPath, body);
        toast.success("Household updated");
      } else {
        const clean: Record<string, unknown> = {};
        for (const [k, v] of Object.entries(body)) {
          if (v !== null) clean[k] = v;
        }
        await hs.records.create("households", clean);
        toast.success("Household added");
      }
      setHouseholdDialogOpen(false);
      await refresh(hs);
    } catch (err) {
      setHouseholdFormError(err instanceof Error ? err.message : "Could not save household.");
    } finally {
      setHouseholdSaving(false);
    }
  };

  const handleDeleteHousehold = async () => {
    const hs = hsRef.current;
    if (!hs || !editingHouseholdPath) return;
    try {
      await hs.records.delete(editingHouseholdPath);
      setHouseholdDialogOpen(false);
      toast.success("Household deleted");
      await refresh(hs);
    } catch (err) {
      setHouseholdFormError(err instanceof Error ? err.message : "Could not delete household.");
    }
  };

  // CSV Import / Export
  const handleImportFileChange = async (ev: React.ChangeEvent<HTMLInputElement>) => {
    const file = ev.target.files?.[0];
    if (!file) return;
    const text = await file.text();
    const rows = parseCsv(text).filter((r) => r.name);
    setPendingImportRows(rows);
    setImportSummary(
      rows.length > 0
        ? `Ready to import ${rows.length} ${rows.length === 1 ? "person" : "people"}.`
        : "No valid rows found (make sure there is a 'name' column).",
    );
  };

  const handleRunImport = async () => {
    const hs = hsRef.current;
    if (!hs || pendingImportRows.length === 0) return;
    setImporting(true);
    try {
      const createdByName = new Map<string, string>();
      for (const c of contacts) {
        createdByName.set((c.name || "").trim().toLowerCase(), c.path);
      }

      let createdCount = 0;
      for (const row of pendingImportRows) {
        if (!row.name) continue;
        const key = row.name.trim().toLowerCase();
        let path = createdByName.get(key);
        if (!path) {
          const body: Record<string, unknown> = { name: row.name.trim() };
          if (row.aliases) {
            body.aliases = row.aliases
              .split(/[;,]/)
              .map((s) => s.trim())
              .filter(Boolean);
          }
          if (row.email) body.email = row.email;
          if (row.phone) body.phone = row.phone;
          if (row.birthday) body.birthday = row.birthday;
          if (row.notes) body.notes = row.notes;
          const created = await hs.records.create<Contact>("contacts", body);
          path = created.path;
          createdByName.set(key, path);
          createdCount++;
        }
      }

      const hhGroups = new Map<
        string,
        {
          name: string;
          members: Set<string>;
          line1: string;
          line2: string;
          city: string;
          state: string;
          postal_code: string;
          country: string;
        }
      >();
      for (const row of pendingImportRows) {
        if (!row.name) continue;
        const hhKey = row.household || (row.line1 ? `${row.name} Home` : "");
        if (!hhKey) continue;
        const personPath = createdByName.get(row.name.trim().toLowerCase());
        if (!personPath) continue;
        const entry = hhGroups.get(hhKey) || {
          name: hhKey,
          members: new Set<string>(),
          line1: row.line1 || "",
          line2: row.line2 || "",
          city: row.city || "",
          state: row.state || "",
          postal_code: row.postal_code || "",
          country: row.country || "",
        };
        entry.members.add(personPath);
        hhGroups.set(hhKey, entry);
      }

      for (const entry of hhGroups.values()) {
        const body: Record<string, unknown> = {
          name: entry.name,
          members: [...entry.members],
        };
        for (const k of ["line1", "line2", "city", "state", "postal_code", "country"] as const) {
          if (entry[k]) body[k] = entry[k];
        }
        await hs.records.create("households", body);
      }

      const linkedPairs = new Set<string>();
      for (const row of pendingImportRows) {
        if (!row.name || !row.partner) continue;
        const a = createdByName.get(row.name.trim().toLowerCase());
        const b = createdByName.get(row.partner.trim().toLowerCase());
        if (!a || !b || a === b) continue;
        const pairKey = [a, b].sort().join("|");
        if (linkedPairs.has(pairKey)) continue;
        linkedPairs.add(pairKey);
        await hs.records.create("person_relationships", {
          person_a: a,
          person_b: b,
          kind: "partner",
        });
      }

      await refresh(hs);
      setImportDialogOpen(false);
      toast.success(`Imported ${createdCount} ${createdCount === 1 ? "person" : "people"}`);
    } catch (err) {
      setImportSummary(err instanceof Error ? err.message : "Could not import CSV.");
    } finally {
      setImporting(false);
    }
  };

  const contactToExportRow = (c: Contact): CsvRow => {
    const hh = householdsForContact(c.path)[0] || null;
    const partner = relationshipsForContact(c.path).find((r) => r.label === "Partner")?.other;
    return {
      name: c.name || "",
      aliases: Array.isArray(c.aliases) ? c.aliases.join("; ") : "",
      email: c.email || "",
      phone: c.phone || "",
      birthday: c.birthday || "",
      partner: partner ? partner.name : "",
      household: hh ? hh.name : "",
      line1: hh?.line1 || "",
      line2: hh?.line2 || "",
      city: hh?.city || "",
      state: hh?.state || "",
      postal_code: hh?.postal_code || "",
      country: hh?.country || "",
      notes: c.notes || "",
    };
  };

  const handleExportCsv = () => {
    const headers = [
      "name",
      "aliases",
      "email",
      "phone",
      "birthday",
      "partner",
      "household",
      "line1",
      "line2",
      "city",
      "state",
      "postal_code",
      "country",
      "notes",
    ];
    const rows: CsvRow[] = [];

    if (exportCombine) {
      const covered = new Set<string>();
      for (const h of households) {
        const members = (h.members || [])
          .map((p) => contactsByPath.get(p))
          .filter((m): m is Contact => Boolean(m));
        if (members.length === 0) continue;
        members.forEach((m) => covered.add(m.path));
        rows.push({
          name: members.map((m) => m.name).join(" & "),
          aliases: "",
          email: members.map((m) => m.email).filter(Boolean).join("; "),
          phone: members.map((m) => m.phone).filter(Boolean).join("; "),
          birthday: "",
          partner: "",
          household: h.name,
          line1: h.line1 || "",
          line2: h.line2 || "",
          city: h.city || "",
          state: h.state || "",
          postal_code: h.postal_code || "",
          country: h.country || "",
          notes: "",
        });
      }
      for (const c of contacts) {
        if (covered.has(c.path)) continue;
        rows.push(contactToExportRow(c));
      }
    } else {
      for (const c of contacts) {
        rows.push(contactToExportRow(c));
      }
    }

    downloadCsv("people.csv", headers, rows);
    setExportDialogOpen(false);
    toast.success(`Exported ${rows.length} row${rows.length === 1 ? "" : "s"}`);
  };

  const handleDownloadTemplate = () => {
    downloadCsv(
      "people-template.csv",
      [
        "name",
        "aliases",
        "email",
        "phone",
        "birthday",
        "partner",
        "household",
        "line1",
        "city",
        "state",
        "postal_code",
        "notes",
      ],
      [
        {
          name: "Sam Rivera",
          aliases: "Sammy",
          email: "sam@example.com",
          phone: "555-0100",
          birthday: "1988-04-12",
          partner: "Alex Rivera",
          household: "Rivera Home",
          line1: "123 Maple St",
          city: "Portland",
          state: "OR",
          postal_code: "97205",
          notes: "",
        },
      ],
    );
  };

  const copyAddress = async (addr: string) => {
    try {
      await navigator.clipboard.writeText(addr);
      toast.success("Address copied");
    } catch {
      toast.error("Could not copy to clipboard");
    }
  };

  return (
    <div className="min-h-screen bg-background">
      <Toaster position="bottom-right" />

      <main className="mx-auto max-w-5xl space-y-6 px-4 py-6 sm:px-6">
        {/* Header */}
        <header className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
          <div className="flex flex-wrap items-center gap-2.5">
            <h1 className="text-2xl font-semibold tracking-tight text-foreground">People</h1>
            {!loading && <Badge variant="secondary">{countLabel}</Badge>}
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Badge
              variant="outline"
              className={cn(
                "gap-1.5 font-normal",
                liveOnline
                  ? "border-transparent bg-ok-soft text-ok-ink"
                  : "border-transparent bg-danger-soft text-destructive",
              )}
            >
              <span
                className={cn(
                  "size-1.5 rounded-full",
                  liveOnline ? "bg-ok" : "bg-destructive",
                )}
              />
              {liveOnline ? "Live sync on" : "Offline"}
            </Badge>
            <Button
              size="sm"
              onClick={() =>
                activeTab === "people" ? openPersonDialog(null) : openHouseholdDialog(null)
              }
            >
              <Plus className="mr-1.5 size-4" />
              {activeTab === "people" ? "Add person" : "Add household"}
            </Button>
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="outline" size="icon" className="size-8" aria-label="More actions">
                  <MoreHorizontal className="size-4" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuItem
                  onClick={() => {
                    setPendingImportRows([]);
                    setImportSummary("");
                    setImportDialogOpen(true);
                  }}
                >
                  <Upload className="mr-2 size-4" />
                  Import CSV…
                </DropdownMenuItem>
                <DropdownMenuItem
                  onClick={() => {
                    setExportCombine(false);
                    setExportDialogOpen(true);
                  }}
                >
                  <Download className="mr-2 size-4" />
                  Export CSV…
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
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
          onValueChange={(v) => setActiveTab(v === "households" ? "households" : "people")}
          className="space-y-4"
        >
          <div className="flex flex-wrap items-center justify-between gap-3">
            <TabsList>
              <TabsTrigger value="people" className="gap-1.5">
                <Users className="size-4" />
                People
              </TabsTrigger>
              <TabsTrigger value="households" className="gap-1.5">
                <Home className="size-4" />
                Households
              </TabsTrigger>
            </TabsList>

            {activeTab === "people" && (
              <Button
                variant={favoritesOnly ? "default" : "outline"}
                size="sm"
                aria-pressed={favoritesOnly}
                onClick={() => setFavoritesOnly((prev) => !prev)}
              >
                <Star className={cn("mr-1.5 size-3.5", favoritesOnly && "fill-current")} />
                Favorites
              </Button>
            )}
          </div>

          {/* Search */}
          <div className="relative">
            <Search className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              type="search"
              className="bg-card pl-9"
              placeholder="Search by name, alias, city, email, or phone…"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
            />
          </div>

          {/* People View */}
          <TabsContent value="people">
            {loading ? (
              <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                <Skeleton className="h-32 rounded-xl" />
                <Skeleton className="h-32 rounded-xl" />
                <Skeleton className="h-32 rounded-xl" />
              </div>
            ) : filteredContacts.length === 0 ? (
              <EmptyState
                icon={<Users className="size-6 text-muted-foreground" />}
                title="No people found"
                detail={
                  contacts.length === 0
                    ? "Add family or friends to build your household directory."
                    : "Try clearing your search or favorites filter."
                }
                action={
                  contacts.length === 0 ? (
                    <Button size="sm" onClick={() => openPersonDialog(null)}>
                      <Plus className="mr-1.5 size-4" />
                      Add person
                    </Button>
                  ) : undefined
                }
              />
            ) : (
              <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                {filteredContacts.map((c) => {
                  const acct = c.account ? accountsByPath.get(c.account) : null;
                  const memberHouseholds = householdsForContact(c.path);
                  const contactLine = [c.phone, c.email].filter(Boolean).join(" · ");
                  return (
                    <Card
                      key={c.path}
                      role="button"
                      tabIndex={0}
                      onClick={() => setViewingContactPath(c.path)}
                      onKeyDown={(ev) => {
                        if (ev.key === "Enter" || ev.key === " ") {
                          ev.preventDefault();
                          setViewingContactPath(c.path);
                        }
                      }}
                      className="group cursor-pointer transition-all hover:border-primary/50 hover:shadow-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      <CardContent className="space-y-2.5 pt-4">
                        <div className="flex items-start justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-2.5">
                            <Avatar className="size-9 shrink-0">
                              <AvatarFallback className="bg-accent text-xs font-semibold text-accent-foreground">
                                {initialsFor(c.name)}
                              </AvatarFallback>
                            </Avatar>
                            <div className="min-w-0">
                              <h2 className="truncate font-semibold text-foreground">{c.name}</h2>
                              {Array.isArray(c.aliases) && c.aliases.length > 0 && (
                                <p className="truncate text-xs text-muted-foreground">
                                  Also: {c.aliases.join(", ")}
                                </p>
                              )}
                            </div>
                          </div>
                          <Button
                            type="button"
                            variant="ghost"
                            size="icon"
                            className={cn(
                              "size-7 shrink-0",
                              c.favorite
                                ? "text-amber-500 hover:text-amber-600"
                                : "text-muted-foreground/60 hover:text-foreground",
                            )}
                            aria-label={c.favorite ? "Remove from favorites" : "Add to favorites"}
                            onClick={(ev) => toggleFavorite(c, ev)}
                          >
                            <Star className={cn("size-4", c.favorite && "fill-current")} />
                          </Button>
                        </div>

                        {contactLine && (
                          <p className="truncate text-xs text-muted-foreground">{contactLine}</p>
                        )}

                        {(c.birthday || c.account || memberHouseholds.length > 0) && (
                          <div className="flex flex-wrap gap-1.5 pt-0.5">
                            {c.birthday && (
                              <Badge variant="outline" className="gap-1 text-xs font-normal">
                                <Cake className="size-3" />
                                {c.birthday}
                              </Badge>
                            )}
                            {c.account && (
                              <Badge className="gap-1 border-transparent bg-accent text-xs font-normal text-accent-foreground hover:bg-accent">
                                <UserCheck className="size-3" />
                                {acct ? acct.display_name || acct.id : "Homestead member"}
                              </Badge>
                            )}
                            {memberHouseholds.map((h) => (
                              <Badge key={h.path} variant="secondary" className="text-xs font-normal">
                                {h.name}
                              </Badge>
                            ))}
                          </div>
                        )}
                      </CardContent>
                    </Card>
                  );
                })}
              </div>
            )}
          </TabsContent>

          {/* Households View */}
          <TabsContent value="households">
            {loading ? (
              <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                <Skeleton className="h-32 rounded-xl" />
                <Skeleton className="h-32 rounded-xl" />
              </div>
            ) : filteredHouseholds.length === 0 ? (
              <EmptyState
                icon={<Home className="size-6 text-muted-foreground" />}
                title="No households yet"
                detail="Group people who share a home, mailing address, and Wi-Fi network."
                action={
                  households.length === 0 ? (
                    <Button size="sm" onClick={() => openHouseholdDialog(null)}>
                      <Plus className="mr-1.5 size-4" />
                      Add household
                    </Button>
                  ) : undefined
                }
              />
            ) : (
              <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                {filteredHouseholds.map((h) => {
                  const memberNames = (h.members || [])
                    .map((p) => contactsByPath.get(p)?.name)
                    .filter(Boolean);
                  const addr = formatAddress(h);
                  return (
                    <Card
                      key={h.path}
                      role="button"
                      tabIndex={0}
                      onClick={() => openHouseholdDialog(h.path)}
                      onKeyDown={(ev) => {
                        if (ev.key === "Enter" || ev.key === " ") {
                          ev.preventDefault();
                          openHouseholdDialog(h.path);
                        }
                      }}
                      className="cursor-pointer transition-all hover:border-primary/50 hover:shadow-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      <CardContent className="space-y-2.5 pt-4">
                        <div className="flex items-center gap-2">
                          <div className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-accent text-accent-foreground">
                            <Home className="size-4" />
                          </div>
                          <h2 className="truncate font-semibold text-foreground">{h.name}</h2>
                        </div>
                        {memberNames.length > 0 && (
                          <p className="text-xs font-medium text-foreground/80">
                            {memberNames.join(", ")}
                          </p>
                        )}
                        {addr && (
                          <p className="whitespace-pre-line text-xs text-muted-foreground">
                            {addr}
                          </p>
                        )}
                        {h.wifi_network && (
                          <Badge variant="secondary" className="gap-1 text-xs font-normal">
                            <Wifi className="size-3" />
                            Wi-Fi: {h.wifi_network}
                          </Badge>
                        )}
                      </CardContent>
                    </Card>
                  );
                })}
              </div>
            )}
          </TabsContent>
        </Tabs>
      </main>

      {/* Person Detail Dialog */}
      <Dialog
        open={Boolean(viewingContact)}
        onOpenChange={(open) => {
          if (!open) setViewingContactPath(null);
        }}
      >
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-xl">
          {viewingContact && (
            <div className="space-y-5">
              <DialogHeader>
                <div className="flex flex-wrap items-center justify-between gap-2 pr-6">
                  <div className="flex items-center gap-2.5">
                    <Avatar className="size-10">
                      <AvatarFallback className="bg-accent font-semibold text-accent-foreground">
                        {initialsFor(viewingContact.name)}
                      </AvatarFallback>
                    </Avatar>
                    <DialogTitle className="text-xl">{viewingContact.name}</DialogTitle>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      className={cn(
                        "size-8",
                        viewingContact.favorite
                          ? "text-amber-500 hover:text-amber-600"
                          : "text-muted-foreground",
                      )}
                      aria-label="Toggle favorite"
                      onClick={() => toggleFavorite(viewingContact)}
                    >
                      <Star
                        className={cn("size-4", viewingContact.favorite && "fill-current")}
                      />
                    </Button>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => openPersonDialog(viewingContact.path)}
                    >
                      <Pencil className="mr-1.5 size-3.5" />
                      Edit
                    </Button>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="text-destructive hover:bg-danger-soft hover:text-destructive"
                      onClick={() => handleDeleteContact(viewingContact)}
                    >
                      <Trash2 className="mr-1.5 size-3.5" />
                      Delete
                    </Button>
                  </div>
                </div>
              </DialogHeader>

              {/* Contact Metadata */}
              <div className="space-y-2 text-sm">
                {Array.isArray(viewingContact.aliases) && viewingContact.aliases.length > 0 && (
                  <p className="text-muted-foreground">
                    <strong className="font-medium text-foreground">Aliases:</strong>{" "}
                    {viewingContact.aliases.join(", ")}
                  </p>
                )}
                {viewingContact.email && (
                  <p className="flex items-center gap-2 text-muted-foreground">
                    <Mail className="size-4 shrink-0 text-muted-foreground/80" />
                    <span>{viewingContact.email}</span>
                  </p>
                )}
                {viewingContact.phone && (
                  <p className="flex items-center gap-2 text-muted-foreground">
                    <Phone className="size-4 shrink-0 text-muted-foreground/80" />
                    <span>{viewingContact.phone}</span>
                  </p>
                )}
                {viewingContact.birthday && (
                  <p className="flex items-center gap-2 text-muted-foreground">
                    <Cake className="size-4 shrink-0 text-muted-foreground/80" />
                    <span>{viewingContact.birthday}</span>
                  </p>
                )}
                {viewingContact.account && (
                  <p className="flex items-center gap-2 text-muted-foreground">
                    <UserCheck className="size-4 shrink-0 text-muted-foreground/80" />
                    <span>
                      Homestead account:{" "}
                      {accountsByPath.get(viewingContact.account)?.display_name ||
                        viewingContact.account}
                    </span>
                  </p>
                )}
                {viewingContact.notes && (
                  <p className="rounded-lg bg-muted/60 p-3 text-sm text-foreground">
                    {viewingContact.notes}
                  </p>
                )}
                {!viewingContact.aliases?.length &&
                  !viewingContact.email &&
                  !viewingContact.phone &&
                  !viewingContact.birthday &&
                  !viewingContact.account &&
                  !viewingContact.notes && (
                    <p className="text-sm text-muted-foreground">No extra details yet.</p>
                  )}
              </div>

              <Separator />

              {/* Households */}
              <div className="space-y-2.5">
                <h3 className="text-sm font-semibold text-foreground">Households</h3>
                {householdsForContact(viewingContact.path).length === 0 ? (
                  <p className="text-sm text-muted-foreground">
                    Not assigned to a household yet.
                  </p>
                ) : (
                  <div className="space-y-2">
                    {householdsForContact(viewingContact.path).map((h) => {
                      const addr = formatAddress(h);
                      return (
                        <div
                          key={h.path}
                          className="flex items-start justify-between gap-3 rounded-lg border border-border bg-muted/40 p-3"
                        >
                          <div className="space-y-1 text-sm">
                            <p className="font-medium text-foreground">{h.name}</p>
                            {addr && (
                              <p className="flex items-start gap-1.5 whitespace-pre-line text-xs text-muted-foreground">
                                <MapPin className="mt-0.5 size-3.5 shrink-0" />
                                <span>{addr}</span>
                              </p>
                            )}
                            {h.wifi_network && (
                              <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
                                <Wifi className="size-3.5 shrink-0" />
                                <span>Wi-Fi: {h.wifi_network}</span>
                              </p>
                            )}
                          </div>
                          {addr && (
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              onClick={() => copyAddress(addr)}
                            >
                              <Copy className="mr-1.5 size-3.5" />
                              Copy address
                            </Button>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>

              <Separator />

              {/* Relationships */}
              <div className="space-y-3">
                <h3 className="text-sm font-semibold text-foreground">
                  Family &amp; Relationships
                </h3>
                {relationshipsForContact(viewingContact.path).length === 0 ? (
                  <p className="text-sm text-muted-foreground">No relationships recorded yet.</p>
                ) : (
                  <ul className="divide-y divide-border rounded-lg border border-border">
                    {relationshipsForContact(viewingContact.path).map(({ rel, label, other }) => (
                      <li
                        key={rel.path}
                        className="flex items-center justify-between gap-2 px-3 py-2 text-sm"
                      >
                        <button
                          type="button"
                          onClick={() => setViewingContactPath(other.path)}
                          className="flex items-center gap-2 text-left hover:underline"
                        >
                          <Badge variant="secondary" className="font-normal">
                            {label}
                          </Badge>
                          <span className="font-medium text-foreground">{other.name}</span>
                        </button>
                        <Button
                          type="button"
                          variant="ghost"
                          size="sm"
                          className="h-7 text-xs text-muted-foreground hover:text-destructive"
                          onClick={() => handleRemoveRelationship(rel.path)}
                        >
                          Remove
                        </Button>
                      </li>
                    ))}
                  </ul>
                )}

                <form
                  onSubmit={handleAddRelationship}
                  className="grid gap-2 pt-1 sm:grid-cols-[140px_1fr_auto]"
                >
                  <Select
                    value={relKind}
                    onValueChange={(v) =>
                      setRelKind(v as "partner" | "parent" | "child" | "sibling")
                    }
                  >
                    <SelectTrigger>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="partner">Partner of</SelectItem>
                      <SelectItem value="parent">Parent of</SelectItem>
                      <SelectItem value="child">Child of</SelectItem>
                      <SelectItem value="sibling">Sibling of</SelectItem>
                    </SelectContent>
                  </Select>

                  <Select
                    value={relOther || NONE_VALUE}
                    onValueChange={(v) => setRelOther(v === NONE_VALUE ? "" : v)}
                    disabled={relCandidates.length === 0}
                  >
                    <SelectTrigger>
                      <SelectValue placeholder="Add another person first" />
                    </SelectTrigger>
                    <SelectContent>
                      {relCandidates.length === 0 ? (
                        <SelectItem value={NONE_VALUE}>Add another person first</SelectItem>
                      ) : (
                        relCandidates.map((other) => (
                          <SelectItem key={other.path} value={other.path}>
                            {other.name}
                          </SelectItem>
                        ))
                      )}
                    </SelectContent>
                  </Select>

                  <Button type="submit" variant="secondary" disabled={!relOther}>
                    <Link2 className="mr-1.5 size-3.5" />
                    Add link
                  </Button>
                </form>
              </div>
            </div>
          )}
        </DialogContent>
      </Dialog>

      {/* Add/Edit Person Dialog */}
      <Dialog open={personDialogOpen} onOpenChange={setPersonDialogOpen}>
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>{editingContactPath ? "Edit Person" : "Add Person"}</DialogTitle>
          </DialogHeader>
          <form onSubmit={handlePersonSubmit} className="space-y-4">
            <div className="space-y-1.5">
              <Label htmlFor="pf-name">Name *</Label>
              <Input
                id="pf-name"
                required
                placeholder="e.g. Sam Rivera"
                value={personForm.name}
                onChange={(e) => setPersonForm((f) => ({ ...f, name: e.target.value }))}
              />
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="pf-aliases">Aliases / nicknames (comma-separated)</Label>
              <Input
                id="pf-aliases"
                placeholder="e.g. Sammy, Uncle Sam"
                value={personForm.aliases}
                onChange={(e) => setPersonForm((f) => ({ ...f, aliases: e.target.value }))}
              />
            </div>

            <div className="grid gap-3 sm:grid-cols-2">
              <div className="space-y-1.5">
                <Label htmlFor="pf-email">Email</Label>
                <Input
                  id="pf-email"
                  type="email"
                  placeholder="sam@example.com"
                  value={personForm.email}
                  onChange={(e) => setPersonForm((f) => ({ ...f, email: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="pf-phone">Phone</Label>
                <Input
                  id="pf-phone"
                  type="tel"
                  placeholder="(555) 123-4567"
                  value={personForm.phone}
                  onChange={(e) => setPersonForm((f) => ({ ...f, phone: e.target.value }))}
                />
              </div>
            </div>

            <div className="grid gap-3 sm:grid-cols-2">
              <div className="space-y-1.5">
                <Label htmlFor="pf-birthday">Birthday</Label>
                <Input
                  id="pf-birthday"
                  placeholder="YYYY-MM-DD or MM-DD"
                  value={personForm.birthday}
                  onChange={(e) => setPersonForm((f) => ({ ...f, birthday: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label>Homestead account</Label>
                <Select
                  value={personForm.account || NONE_VALUE}
                  onValueChange={(v) =>
                    setPersonForm((f) => ({ ...f, account: v === NONE_VALUE ? "" : v }))
                  }
                >
                  <SelectTrigger>
                    <SelectValue placeholder="None" />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={NONE_VALUE}>None</SelectItem>
                    {accounts.map((a) => (
                      <SelectItem key={a.path} value={a.path}>
                        {a.display_name || a.id || a.path}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="pf-notes">Notes</Label>
              <Textarea
                id="pf-notes"
                rows={3}
                placeholder="Allergies, gift ideas, how you met…"
                value={personForm.notes}
                onChange={(e) => setPersonForm((f) => ({ ...f, notes: e.target.value }))}
              />
            </div>

            <label className="flex cursor-pointer items-center gap-2 text-sm">
              <Checkbox
                checked={personForm.favorite}
                onCheckedChange={(checked) =>
                  setPersonForm((f) => ({ ...f, favorite: Boolean(checked) }))
                }
              />
              <span>Star as favorite</span>
            </label>

            {personFormError && (
              <p className="text-xs text-destructive" role="alert">
                {personFormError}
              </p>
            )}

            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                onClick={() => setPersonDialogOpen(false)}
              >
                Cancel
              </Button>
              <Button type="submit" disabled={personSaving}>
                {personSaving ? "Saving…" : "Save"}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Add/Edit Household Dialog */}
      <Dialog open={householdDialogOpen} onOpenChange={setHouseholdDialogOpen}>
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>
              {editingHouseholdPath ? "Edit Household" : "Add Household"}
            </DialogTitle>
          </DialogHeader>
          <form onSubmit={handleHouseholdSubmit} className="space-y-4">
            <div className="space-y-1.5">
              <Label htmlFor="hf-name">Household name *</Label>
              <Input
                id="hf-name"
                required
                placeholder="e.g. Rivera Home, Lake Cabin"
                value={householdForm.name}
                onChange={(e) => setHouseholdForm((f) => ({ ...f, name: e.target.value }))}
              />
            </div>

            <div className="space-y-2">
              <Label>Members</Label>
              {sortedContacts.length === 0 ? (
                <p className="text-xs text-muted-foreground">
                  Add people first to assign them to this household.
                </p>
              ) : (
                <div className="flex max-h-40 flex-wrap gap-2 overflow-y-auto rounded-lg border border-border bg-muted/30 p-2.5">
                  {sortedContacts.map((c) => {
                    const checked = householdForm.members.includes(c.path);
                    return (
                      <label
                        key={c.path}
                        className={cn(
                          "flex cursor-pointer items-center gap-1.5 rounded-full border px-3 py-1 text-xs transition-colors",
                          checked
                            ? "border-primary bg-accent text-accent-foreground"
                            : "border-border bg-card text-foreground hover:bg-muted",
                        )}
                      >
                        <Checkbox
                          checked={checked}
                          onCheckedChange={() => toggleHouseholdMember(c.path)}
                          className="size-3.5"
                        />
                        <span>{c.name}</span>
                      </label>
                    );
                  })}
                </div>
              )}
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="hf-line1">Address line 1</Label>
              <Input
                id="hf-line1"
                placeholder="123 Maple St"
                value={householdForm.line1}
                onChange={(e) => setHouseholdForm((f) => ({ ...f, line1: e.target.value }))}
              />
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="hf-line2">Address line 2</Label>
              <Input
                id="hf-line2"
                placeholder="Apt 4B"
                value={householdForm.line2}
                onChange={(e) => setHouseholdForm((f) => ({ ...f, line2: e.target.value }))}
              />
            </div>

            <div className="grid gap-3 sm:grid-cols-3">
              <div className="space-y-1.5">
                <Label htmlFor="hf-city">City</Label>
                <Input
                  id="hf-city"
                  value={householdForm.city}
                  onChange={(e) => setHouseholdForm((f) => ({ ...f, city: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="hf-state">State / Region</Label>
                <Input
                  id="hf-state"
                  value={householdForm.state}
                  onChange={(e) => setHouseholdForm((f) => ({ ...f, state: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="hf-postal">Postal code</Label>
                <Input
                  id="hf-postal"
                  value={householdForm.postal_code}
                  onChange={(e) =>
                    setHouseholdForm((f) => ({ ...f, postal_code: e.target.value }))
                  }
                />
              </div>
            </div>

            <div className="grid gap-3 sm:grid-cols-2">
              <div className="space-y-1.5">
                <Label htmlFor="hf-country">Country</Label>
                <Input
                  id="hf-country"
                  value={householdForm.country}
                  onChange={(e) => setHouseholdForm((f) => ({ ...f, country: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="hf-wifi">Wi-Fi network (SSID)</Label>
                <Input
                  id="hf-wifi"
                  placeholder="Optional"
                  value={householdForm.wifi_network}
                  onChange={(e) =>
                    setHouseholdForm((f) => ({ ...f, wifi_network: e.target.value }))
                  }
                />
              </div>
            </div>

            {householdFormError && (
              <p className="text-xs text-destructive" role="alert">
                {householdFormError}
              </p>
            )}

            <DialogFooter className="gap-2 sm:justify-between">
              {editingHouseholdPath ? (
                <Button
                  type="button"
                  variant="outline"
                  className="text-destructive hover:bg-danger-soft hover:text-destructive"
                  onClick={handleDeleteHousehold}
                >
                  <Trash2 className="mr-1.5 size-4" />
                  Delete
                </Button>
              ) : (
                <div />
              )}
              <div className="flex items-center gap-2">
                <Button
                  type="button"
                  variant="outline"
                  onClick={() => setHouseholdDialogOpen(false)}
                >
                  Cancel
                </Button>
                <Button type="submit" disabled={householdSaving}>
                  {householdSaving ? "Saving…" : "Save"}
                </Button>
              </div>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Import CSV Dialog */}
      <Dialog open={importDialogOpen} onOpenChange={setImportDialogOpen}>
        <DialogContent className="sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>Import People from CSV</DialogTitle>
          </DialogHeader>
          <div className="space-y-4">
            <p className="text-sm text-muted-foreground">
              Expected columns: <code className="rounded bg-muted px-1">name</code> (required),
              plus optional <code className="rounded bg-muted px-1">aliases</code>,{" "}
              <code className="rounded bg-muted px-1">email</code>,{" "}
              <code className="rounded bg-muted px-1">phone</code>,{" "}
              <code className="rounded bg-muted px-1">birthday</code>,{" "}
              <code className="rounded bg-muted px-1">partner</code>,{" "}
              <code className="rounded bg-muted px-1">household</code>,{" "}
              <code className="rounded bg-muted px-1">line1</code>,{" "}
              <code className="rounded bg-muted px-1">line2</code>,{" "}
              <code className="rounded bg-muted px-1">city</code>,{" "}
              <code className="rounded bg-muted px-1">state</code>,{" "}
              <code className="rounded bg-muted px-1">postal_code</code>,{" "}
              <code className="rounded bg-muted px-1">country</code>,{" "}
              <code className="rounded bg-muted px-1">notes</code>.
            </p>
            <div>
              <Button type="button" variant="outline" size="sm" onClick={handleDownloadTemplate}>
                <Download className="mr-1.5 size-4" />
                Download CSV template
              </Button>
            </div>
            <div className="space-y-1.5">
              <Label htmlFor="import-file">CSV file</Label>
              <Input
                id="import-file"
                type="file"
                accept=".csv,text/csv"
                onChange={handleImportFileChange}
              />
            </div>
            {importSummary && (
              <p className="text-sm text-muted-foreground" role="status">
                {importSummary}
              </p>
            )}
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setImportDialogOpen(false)}>
              Cancel
            </Button>
            <Button
              type="button"
              disabled={pendingImportRows.length === 0 || importing}
              onClick={handleRunImport}
            >
              {importing ? "Importing…" : "Import rows"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Export CSV Dialog */}
      <Dialog open={exportDialogOpen} onOpenChange={setExportDialogOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>Export People to CSV</DialogTitle>
          </DialogHeader>
          <div className="space-y-4">
            <p className="text-sm text-muted-foreground">
              Download your directory with addresses and partner names joined into a
              spreadsheet-ready CSV.
            </p>
            <label className="flex cursor-pointer items-start gap-2.5 text-sm">
              <Checkbox
                checked={exportCombine}
                onCheckedChange={(checked) => setExportCombine(Boolean(checked))}
                className="mt-0.5"
              />
              <span>
                Combine household members into one row (great for holiday card mailing lists)
              </span>
            </label>
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setExportDialogOpen(false)}>
              Cancel
            </Button>
            <Button type="button" onClick={handleExportCsv}>
              <Download className="mr-1.5 size-4" />
              Download CSV
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

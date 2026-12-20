import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  Camera,
  ChevronDown,
  ChevronUp,
  MoreHorizontal,
  Plus,
  ShoppingCart,
  Sparkles,
  Star,
  Store,
  Trash2,
  X,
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
import { Label } from "@homestead/ui";
import { Checkbox } from "@homestead/ui";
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
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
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
import {
  CONFETTI_COLORS,
  MAX_IMAGE_BYTES,
  STORE_SECTIONS,
  sectionLabel,
  sectionRank,
} from "./constants";
interface GroceryItemData {
  item: string;
  aisle?: string | null;
  quantity?: string | null;
  notes?: string | null;
  store?: string | null;
  checked?: boolean;
  checked_time?: string | null;
}

interface StoreData {
  name: string;
  sort_order?: number;
}

type GroceryItemRecord = HomesteadRecord<GroceryItemData>;
type StoreRecord = HomesteadRecord<StoreData>;

interface StoreGroup {
  store: StoreRecord | null;
  items: GroceryItemRecord[];
}

interface ConfirmDialogState {
  title: string;
  message: string;
  confirmLabel: string;
  onConfirm: () => Promise<void>;
}

const NO_STORE_VALUE = "__none__";
const AUTO_SECTION_VALUE = "__auto__";

function sortItems(records: GroceryItemRecord[]): GroceryItemRecord[] {
  return [...records].sort((a, b) => {
    const rankA = sectionRank(a.aisle);
    const rankB = sectionRank(b.aisle);
    if (rankA !== rankB) return rankA - rankB;
    const aisleA = sectionLabel(a.aisle).toLowerCase();
    const aisleB = sectionLabel(b.aisle).toLowerCase();
    if (aisleA !== aisleB) return aisleA.localeCompare(aisleB);
    return String(a.create_time || "").localeCompare(String(b.create_time || ""));
  });
}

export function App() {
  const [hs, setHs] = useState<HomesteadClient | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [liveStatus, setLiveStatus] = useState<"on" | "reconnecting">("on");
  const [offlineStatus, setOfflineStatus] = useState<{
    online: boolean;
    pending: number;
    syncing: boolean;
  }>({ online: true, pending: 0, syncing: false });

  const [itemsMap, setItemsMap] = useState<Map<string, GroceryItemRecord>>(() => new Map());
  const [storesMap, setStoresMap] = useState<Map<string, StoreRecord>>(() => new Map());
  const [defaultStorePath, setDefaultStorePath] = useState("");
  const [userPickedStore, setUserPickedStore] = useState<string | null>(null);

  // Panels & dialogs
  const [storePanelOpen, setStorePanelOpen] = useState(false);
  const [showDetails, setShowDetails] = useState(false);
  const [uploadOpen, setUploadOpen] = useState(false);
  const [confirmState, setConfirmState] = useState<ConfirmDialogState | null>(null);
  const [confirmBusy, setConfirmBusy] = useState(false);

  // Add item form
  const [itemText, setItemText] = useState("");
  const [quantityText, setQuantityText] = useState("");
  const [aisleValue, setAisleValue] = useState(AUTO_SECTION_VALUE);
  const [notesText, setNotesText] = useState("");
  const [addingItem, setAddingItem] = useState(false);

  // Add store form
  const [newStoreName, setNewStoreName] = useState("");
  const [addingStore, setAddingStore] = useState(false);

  // Busy flags
  const [isSorting, setIsSorting] = useState(false);
  const [busyPaths, setBusyPaths] = useState<Set<string>>(() => new Set());
  const [clearingStoreKey, setClearingStoreKey] = useState<string | null>(null);

  // Upload photo dialog state
  const [selectedUploadFile, setSelectedUploadFile] = useState<File | null>(null);
  const [uploadPreviewUrl, setUploadPreviewUrl] = useState<string | null>(null);
  const [uploadStoreValue, setUploadStoreValue] = useState<string>(NO_STORE_VALUE);
  const [uploadStatus, setUploadStatus] = useState("");
  const [uploadingPhoto, setUploadingPhoto] = useState(false);

  // Confetti
  const [confettiActive, setConfettiActive] = useState(false);
  const confettiTimerRef = useRef<number | null>(null);

  // Refs for watch handlers & local touch tracking
  const itemInputRef = useRef<HTMLInputElement>(null);
  const newStoreInputRef = useRef<HTMLInputElement>(null);
  const uploadFileInputRef = useRef<HTMLInputElement>(null);
  const itemsRef = useRef<Map<string, GroceryItemRecord>>(itemsMap);
  const storesRef = useRef<Map<string, StoreRecord>>(storesMap);
  const localTouchAtRef = useRef<Map<string, number>>(new Map());
  const prevStoreUncheckedRef = useRef<Map<string, number>>(new Map());
  const seededCelebrationRef = useRef(false);
  const pendingRemoteRef = useRef<string[]>([]);
  const remoteTimerRef = useRef<number | null>(null);

  itemsRef.current = itemsMap;
  storesRef.current = storesMap;

  const markLocalTouch = useCallback((path?: string) => {
    if (!path) return;
    localTouchAtRef.current.set(path, Date.now());
  }, []);

  const wasTouchedLocally = useCallback((path?: string) => {
    if (!path) return false;
    const ts = localTouchAtRef.current.get(path);
    if (!ts) return false;
    if (Date.now() - ts < 4000) return true;
    localTouchAtRef.current.delete(path);
    return false;
  }, []);

  const queueRemoteChangeToast = useCallback((description: string) => {
    if (!description) return;
    pendingRemoteRef.current.push(description);
    if (remoteTimerRef.current !== null) return;
    remoteTimerRef.current = window.setTimeout(() => {
      const batch = pendingRemoteRef.current;
      pendingRemoteRef.current = [];
      remoteTimerRef.current = null;
      if (batch.length === 1) {
        toast(batch[0]);
      } else if (batch.length > 1) {
        toast(`${batch.length} updates to the grocery list`);
      }
    }, 450);
  }, []);

  const launchConfetti = useCallback(() => {
    setConfettiActive(false);
    window.requestAnimationFrame(() => {
      setConfettiActive(true);
    });
    if (confettiTimerRef.current !== null) {
      window.clearTimeout(confettiTimerRef.current);
    }
    confettiTimerRef.current = window.setTimeout(() => {
      setConfettiActive(false);
      confettiTimerRef.current = null;
    }, 2400);
  }, []);

  const sortedStores = useMemo(() => {
    return [...storesMap.values()].sort((a, b) => {
      const orderA = typeof a.sort_order === "number" ? a.sort_order : Number.MAX_SAFE_INTEGER;
      const orderB = typeof b.sort_order === "number" ? b.sort_order : Number.MAX_SAFE_INTEGER;
      if (orderA !== orderB) return orderA - orderB;
      return String(a.name || "").localeCompare(String(b.name || ""));
    });
  }, [storesMap]);

  const effectiveDefaultStore = useMemo(
    () => (defaultStorePath && storesMap.has(defaultStorePath) ? defaultStorePath : ""),
    [defaultStorePath, storesMap],
  );

  const currentSelectedStore = useMemo(() => {
    if (userPickedStore === null) return effectiveDefaultStore;
    if (userPickedStore === "") return "";
    return storesMap.has(userPickedStore) ? userPickedStore : effectiveDefaultStore;
  }, [userPickedStore, effectiveDefaultStore, storesMap]);

  const storeGroups = useMemo<StoreGroup[]>(() => {
    const byStore = new Map<string, StoreGroup>();
    for (const st of sortedStores) {
      byStore.set(st.path, { store: st, items: [] });
    }
    const unassigned: GroceryItemRecord[] = [];
    for (const rec of itemsMap.values()) {
      if (rec.store && byStore.has(rec.store)) {
        byStore.get(rec.store)!.items.push(rec);
      } else {
        unassigned.push(rec);
      }
    }
    const groups: StoreGroup[] = [];
    for (const group of byStore.values()) {
      if (group.items.length > 0) groups.push(group);
    }
    if (unassigned.length > 0) {
      groups.push({ store: null, items: unassigned });
    }
    return groups;
  }, [sortedStores, itemsMap]);

  // Check store completion celebrations
  useEffect(() => {
    if (loading) return;
    if (!seededCelebrationRef.current) {
      for (const group of storeGroups) {
        const key = group.store ? group.store.path : "__none__";
        prevStoreUncheckedRef.current.set(key, group.items.filter((r) => !r.checked).length);
      }
      seededCelebrationRef.current = true;
      return;
    }

    const activeKeys = new Set<string>();
    for (const group of storeGroups) {
      const key = group.store ? group.store.path : "__none__";
      activeKeys.add(key);
      const unchecked = group.items.filter((r) => !r.checked).length;
      const checked = group.items.length - unchecked;
      const prev = prevStoreUncheckedRef.current.get(key);
      if (typeof prev === "number" && prev > 0 && unchecked === 0 && checked > 0) {
        const label = group.store ? group.store.name : "Grocery list";
        toast.success(`${label} complete! Every item checked off.`, { duration: 4500 });
        launchConfetti();
      }
      prevStoreUncheckedRef.current.set(key, unchecked);
    }
    for (const key of [...prevStoreUncheckedRef.current.keys()]) {
      if (!activeKeys.has(key)) prevStoreUncheckedRef.current.delete(key);
    }
  }, [storeGroups, loading, launchConfetti]);

  // Initial load + live watch
  useEffect(() => {
    let cancelled = false;
    let stopItems: (() => void) | null = null;
    let stopStores: (() => void) | null = null;
    let stopOffline: (() => void) | null = null;

    const cleanup = () => {
      if (stopItems) stopItems();
      if (stopStores) stopStores();
      if (stopOffline) stopOffline();
    };

    const onPageHide = () => cleanup();
    window.addEventListener("pagehide", onPageHide);

    (async () => {
      try {
        const client = await connectHomestead();
        if (cancelled) return;
        setHs(client);
        if (client.offline && typeof client.offline.subscribe === "function") {
          stopOffline = client.offline.subscribe((st: any) => {
            setOfflineStatus({
              online: Boolean(st?.online),
              pending: Number(st?.pending || 0),
              syncing: Boolean(st?.syncing),
            });
          });
        }
        client.info?.().then((info) => applyTheme(info)).catch(() => {});

        const [records, stores, state] = await Promise.all([
          client.records.listAll<GroceryItemData>("grocery_items", { order_by: "create_time" }),
          client.records.listAll<StoreData>("stores", { order_by: "create_time" }),
          client.state.get().catch(() => ({} as Record<string, any>)),
        ]);
        if (cancelled) return;

        setDefaultStorePath(typeof state?.default_store === "string" ? state.default_store : "");

        const nextStores = new Map<string, StoreRecord>();
        for (const st of stores) nextStores.set(st.path, st);
        setStoresMap(nextStores);

        const nextItems = new Map<string, GroceryItemRecord>();
        for (const rec of records) nextItems.set(rec.path, rec);
        setItemsMap(nextItems);

        setLoading(false);

        stopItems = client.records.watch<GroceryItemData>(
          "grocery_items",
          (change) => {
            setLiveStatus("on");
            const prev = itemsRef.current.get(change.path);
            const isRemote = !change.local && !wasTouchedLocally(change.path);

            if (change.op === "remove") {
              setItemsMap((cur) => {
                if (!cur.has(change.path)) return cur;
                const next = new Map(cur);
                next.delete(change.path);
                return next;
              });
              if (isRemote && prev?.item) {
                queueRemoteChangeToast(`Removed ${prev.item}`);
              }
            } else if (change.record) {
              const rec = change.record;
              setItemsMap((cur) => {
                const next = new Map(cur);
                next.set(change.path, rec);
                return next;
              });
              if (isRemote && rec.item) {
                if (!prev) {
                  queueRemoteChangeToast(`Added ${rec.item}`);
                } else if (Boolean(prev.checked) !== Boolean(rec.checked)) {
                  queueRemoteChangeToast(
                    rec.checked ? `Checked off ${rec.item}` : `Unchecked ${rec.item}`,
                  );
                }
              }
            }
          },
          {
            onError: () => setLiveStatus("reconnecting"),
          },
        );

        stopStores = client.records.watch<StoreData>(
          "stores",
          (change) => {
            if (change.op === "remove") {
              setStoresMap((cur) => {
                if (!cur.has(change.path)) return cur;
                const next = new Map(cur);
                next.delete(change.path);
                return next;
              });
            } else if (change.record) {
              const rec = change.record;
              setStoresMap((cur) => {
                const next = new Map(cur);
                next.set(change.path, rec);
                return next;
              });
            }
          },
          {
            onError: () => setLiveStatus("reconnecting"),
          },
        );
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
      if (remoteTimerRef.current !== null) window.clearTimeout(remoteTimerRef.current);
      if (confettiTimerRef.current !== null) window.clearTimeout(confettiTimerRef.current);
    };
  }, [wasTouchedLocally, queueRemoteChangeToast]);

  const itemPayloadFromRecord = useCallback((rec: GroceryItemRecord) => {
    const body: Record<string, any> = {
      item: rec.item,
      checked: Boolean(rec.checked),
    };
    if (rec.quantity) body.quantity = rec.quantity;
    if (rec.aisle) body.aisle = rec.aisle;
    if (rec.notes) body.notes = rec.notes;
    if (rec.store && storesRef.current.has(rec.store)) body.store = rec.store;
    if (rec.checked && rec.checked_time) body.checked_time = rec.checked_time;
    return body;
  }, []);

  const totalCount = itemsMap.size;
  const remainingCount = useMemo(
    () => [...itemsMap.values()].filter((r) => !r.checked).length,
    [itemsMap],
  );

  // Add item
  const handleAddItem = async (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!hs || addingItem) return;
    const item = itemText.trim();
    if (!item) return;

    setAddingItem(true);
    setError("");
    const body: Record<string, any> = { item, checked: false };
    const qty = quantityText.trim();
    const aisle = aisleValue === AUTO_SECTION_VALUE ? "" : aisleValue.trim();
    const notes = notesText.trim();
    const store = currentSelectedStore;
    if (qty) body.quantity = qty;
    if (aisle) body.aisle = aisle;
    if (notes) body.notes = notes;
    if (store) body.store = store;

    try {
      const created = await hs.records.create<GroceryItemData>("grocery_items", body);
      markLocalTouch(created.path);
      setItemsMap((cur) => {
        const next = new Map(cur);
        next.set(created.path, created);
        return next;
      });
      setItemText("");
      setQuantityText("");
      setAisleValue(AUTO_SECTION_VALUE);
      setNotesText("");
      itemInputRef.current?.focus();

      // Best-effort client-side AI aisle classification when no aisle was chosen.
      if (!aisle && hs.ai) {
        void hs.ai
          .classify({
            text: item,
            labels: AISLES,
            context: "Choose the most likely grocery store section for this shopping list item.",
            tier: "fast",
          })
          .then(async (res: any) => {
            if (res?.label && typeof res.label === "string") {
              const updated = await hs.records.update<GroceryItemData>(created.path, {
                aisle: res.label,
              });
              setItemsMap((cur) => {
                const next = new Map(cur);
                next.set(updated.path, updated);
                return next;
              });
            }
          })
          .catch(() => {});
      }
    } catch (err: any) {
      setError(err?.message || "Could not add item.");
    } finally {
      setAddingItem(false);
    }
  };

  // Toggle checked
  const handleToggleItem = async (record: GroceryItemRecord, nextChecked: boolean) => {
    if (!hs) return;
    setError("");
    setBusyPaths((cur) => new Set(cur).add(record.path));
    try {
      const patch = nextChecked
        ? { checked: true, checked_time: new Date().toISOString() }
        : { checked: false, checked_time: null };
      markLocalTouch(record.path);
      const updated = await hs.records.update<GroceryItemData>(record.path, patch);
      setItemsMap((cur) => {
        const next = new Map(cur);
        next.set(updated.path, updated);
        return next;
      });
    } catch (err: any) {
      setError(err?.message || "Could not update item.");
    } finally {
      setBusyPaths((cur) => {
        const next = new Set(cur);
        next.delete(record.path);
        return next;
      });
    }
  };

  // Remove single item with undo
  const handleRemoveItem = async (record: GroceryItemRecord) => {
    if (!hs) return;
    setError("");
    setBusyPaths((cur) => new Set(cur).add(record.path));
    const snapshot = { ...record };
    try {
      markLocalTouch(record.path);
      await hs.records.delete(record.path);
      setItemsMap((cur) => {
        const next = new Map(cur);
        next.delete(record.path);
        return next;
      });
      toast(`Deleted ${snapshot.item}`, {
        duration: 6000,
        action: {
          label: "Undo",
          onClick: () => {
            hs.records
              .create<GroceryItemData>("grocery_items", itemPayloadFromRecord(snapshot))
              .then((restored) => {
                markLocalTouch(restored.path);
                setItemsMap((cur) => {
                  const next = new Map(cur);
                  next.set(restored.path, restored);
                  return next;
                });
              })
              .catch((err: any) => toast.error(err?.message || "Could not undo."));
          },
        },
      });
    } catch (err: any) {
      setError(err?.message || "Could not remove item.");
    } finally {
      setBusyPaths((cur) => {
        const next = new Set(cur);
        next.delete(record.path);
        return next;
      });
    }
  };

  // Clear checked items for a store group
  const handleClearChecked = async (group: StoreGroup, checkedItems: GroceryItemRecord[]) => {
    if (!hs || checkedItems.length === 0) return;
    const key = group.store ? group.store.path : "__none__";
    const storeName = group.store ? group.store.name : "No Store";
    setClearingStoreKey(key);
    setError("");
    const snapshots = checkedItems.map((r) => ({ ...r }));
    const deleted: GroceryItemRecord[] = [];
    for (const rec of snapshots) {
      try {
        markLocalTouch(rec.path);
        await hs.records.delete(rec.path);
        deleted.push(rec);
      } catch (err: any) {
        setError(err?.message || "Could not clear some items.");
      }
    }
    if (deleted.length > 0) {
      const deletedPaths = new Set(deleted.map((d) => d.path));
      setItemsMap((cur) => {
        const next = new Map(cur);
        for (const p of deletedPaths) next.delete(p);
        return next;
      });
      const countText = deleted.length === 1 ? "1 item" : `${deleted.length} items`;
      toast(`Cleared ${countText} from ${storeName}`, {
        duration: 6000,
        action: {
          label: "Undo",
          onClick: () => {
            (async () => {
              try {
                const restoredList: GroceryItemRecord[] = [];
                for (const rec of deleted) {
                  const restored = await hs.records.create<GroceryItemData>(
                    "grocery_items",
                    itemPayloadFromRecord(rec),
                  );
                  markLocalTouch(restored.path);
                  restoredList.push(restored);
                }
                setItemsMap((cur) => {
                  const next = new Map(cur);
                  for (const r of restoredList) next.set(r.path, r);
                  return next;
                });
              } catch (err: any) {
                toast.error(err?.message || "Could not undo.");
              }
            })();
          },
        },
      });
    }
    setClearingStoreKey(null);
  };

  // Store management
  const handleAddStore = async (ev: React.FormEvent) => {
    ev.preventDefault();
    if (!hs || addingStore) return;
    const name = newStoreName.trim();
    if (!name) return;
    setAddingStore(true);
    setError("");
    try {
      const created = await hs.records.create<StoreData>("stores", {
        name,
        sort_order: storesMap.size,
      });
      markLocalTouch(created.path);
      setStoresMap((cur) => {
        const next = new Map(cur);
        next.set(created.path, created);
        return next;
      });
      setNewStoreName("");
      toast.success(`Added store ${name}`);
    } catch (err: any) {
      setError(err?.message || "Could not add store.");
    } finally {
      setAddingStore(false);
    }
  };

  const handleToggleDefaultStore = async (st: StoreRecord) => {
    if (!hs) return;
    const isDefault = defaultStorePath === st.path;
    const next = isDefault ? "" : st.path;
    try {
      await hs.state.update({ default_store: next });
      setDefaultStorePath(next);
      toast(next ? `${st.name} set as default store` : "Default store cleared");
    } catch (err: any) {
      setError(err?.message || "Could not update default store.");
    }
  };

  const handleSwapStoreOrder = async (first: StoreRecord, second: StoreRecord) => {
    if (!hs) return;
    const orderFirst = typeof first.sort_order === "number" ? first.sort_order : 0;
    const orderSecond = typeof second.sort_order === "number" ? second.sort_order : orderFirst + 1;
    const nextFirst = orderSecond === orderFirst ? orderFirst + 1 : orderSecond;
    const nextSecond = orderFirst;
    markLocalTouch(first.path);
    markLocalTouch(second.path);
    try {
      const [u1, u2] = await Promise.all([
        hs.records.update<StoreData>(first.path, { sort_order: nextFirst }),
        hs.records.update<StoreData>(second.path, { sort_order: nextSecond }),
      ]);
      setStoresMap((cur) => {
        const next = new Map(cur);
        next.set(u1.path, u1);
        next.set(u2.path, u2);
        return next;
      });
    } catch (err: any) {
      setError(err?.message || "Could not reorder stores.");
    }
  };

  const handleDeleteStoreRequest = (st: StoreRecord) => {
    const assignedCount = [...itemsMap.values()].filter((r) => r.store === st.path).length;
    const msg =
      assignedCount > 0
        ? `Deleting ${st.name} will also delete ${assignedCount} ${assignedCount === 1 ? "item" : "items"} assigned to it.`
        : `Delete ${st.name}?`;
    setConfirmState({
      title: "Delete store?",
      message: msg,
      confirmLabel: "Delete store",
      onConfirm: async () => {
        if (!hs) return;
        const assigned = [...itemsRef.current.values()].filter((r) => r.store === st.path);
        for (const item of assigned) {
          markLocalTouch(item.path);
          await hs.records.delete(item.path);
        }
        markLocalTouch(st.path);
        await hs.records.delete(st.path);

        const deletedItemPaths = new Set(assigned.map((a) => a.path));
        setItemsMap((cur) => {
          const next = new Map(cur);
          for (const p of deletedItemPaths) next.delete(p);
          return next;
        });
        setStoresMap((cur) => {
          const next = new Map(cur);
          next.delete(st.path);
          return next;
        });
        if (defaultStorePath === st.path) {
          setDefaultStorePath("");
          await hs.state.update({ default_store: "" });
        }
        if (userPickedStore === st.path) {
          setUserPickedStore(null);
        }
        toast(`Deleted ${st.name}`);
      },
    });
  };

  // AI sort by section
  const handleSortBySection = async () => {
    if (!hs || isSorting) return;
    const items = [...itemsMap.values()].filter((r) => r.item && r.item.trim());
    if (items.length === 0) return;

    setIsSorting(true);
    setError("");
    try {
      const caps = await hs.ai.capabilities();
      if (!caps.available) {
        toast("Sorting by section needs AI enabled in Homestead Settings.");
        return;
      }

      const sectionList = STORE_SECTIONS.map((s) => `${s.label}: ${s.description}`).join("\n");
      const itemLines = items.map((r, idx) => `${idx}: ${r.item.trim()}`).join("\n");
      const res = await hs.ai.generate<{ assignments?: { index: number; section: string }[] }>({
        tier: "fast",
        system: "Classify each grocery item into the best store section label. Return JSON only.",
        prompt: `Sections:\n${sectionList}\n\nItems:\n${itemLines}`,
        schema: {
          type: "object",
          required: ["assignments"],
          properties: {
            assignments: {
              type: "array",
              items: {
                type: "object",
                required: ["index", "section"],
                properties: {
                  index: { type: "integer" },
                  section: { type: "string", enum: STORE_SECTIONS.map((s) => s.label) },
                },
              },
            },
          },
        },
        max_tokens: 1000,
      });

      const assignments = Array.isArray(res?.data?.assignments) ? res.data.assignments : [];
      let changed = 0;
      const updatedRecords: GroceryItemRecord[] = [];
      for (const entry of assignments) {
        const rec = items[entry.index];
        if (!rec || typeof entry.section !== "string") continue;
        const label = sectionLabel(entry.section);
        if (label && sectionLabel(rec.aisle) !== label) {
          markLocalTouch(rec.path);
          const updated = await hs.records.update<GroceryItemData>(rec.path, { aisle: label });
          updatedRecords.push(updated);
          changed += 1;
        }
      }
      if (updatedRecords.length > 0) {
        setItemsMap((cur) => {
          const next = new Map(cur);
          for (const u of updatedRecords) next.set(u.path, u);
          return next;
        });
      }
      toast.success(
        changed > 0
          ? `Sorted ${items.length} ${items.length === 1 ? "item" : "items"} (${changed} updated)`
          : "List is already sorted into sections",
      );
    } catch (err: any) {
      setError(err?.message || "Could not sort items by section.");
    } finally {
      setIsSorting(false);
    }
  };

  // New list (clear all)
  const handleNewListRequest = () => {
    const count = itemsMap.size;
    if (count === 0) return;
    setConfirmState({
      title: "Start a new list?",
      message: `This will remove all ${count} ${count === 1 ? "item" : "items"} from the grocery list.`,
      confirmLabel: "Clear all items",
      onConfirm: async () => {
        if (!hs) return;
        const snapshots = [...itemsRef.current.values()];
        for (const rec of snapshots) {
          markLocalTouch(rec.path);
          await hs.records.delete(rec.path);
        }
        setItemsMap(new Map());
        toast("Started a new grocery list");
      },
    });
  };

  // Upload list photo helpers
  const resetUploadDialog = useCallback(() => {
    setSelectedUploadFile(null);
    setUploadStatus("");
    setUploadingPhoto(false);
    if (uploadFileInputRef.current) uploadFileInputRef.current.value = "";
    setUploadPreviewUrl((prev) => {
      if (prev) URL.revokeObjectURL(prev);
      return null;
    });
  }, []);

  const handleOpenUploadDialog = () => {
    resetUploadDialog();
    setUploadStoreValue(currentSelectedStore || NO_STORE_VALUE);
    setUploadOpen(true);
  };

  const handleUploadFileChange = (ev: React.ChangeEvent<HTMLInputElement>) => {
    const file = ev.target.files?.[0];
    if (!file) {
      resetUploadDialog();
      return;
    }
    if (!file.type || !file.type.startsWith("image/")) {
      resetUploadDialog();
      setUploadStatus("Please choose an image file.");
      return;
    }
    if (file.size > MAX_IMAGE_BYTES) {
      resetUploadDialog();
      setUploadStatus("Image is too large (maximum 20 MB).");
      return;
    }
    setUploadPreviewUrl((prev) => {
      if (prev) URL.revokeObjectURL(prev);
      return URL.createObjectURL(file);
    });
    setSelectedUploadFile(file);
    setUploadStatus("");
  };

  const handleUploadPhotoSubmit = async () => {
    if (!hs || !selectedUploadFile || uploadingPhoto) return;
    setUploadingPhoto(true);
    setUploadStatus("Uploading photo and reading items…");
    try {
      const caps = await hs.ai.capabilities();
      if (!caps.available || (caps.tiers && caps.tiers.vision === false)) {
        setUploadStatus("Vision AI is not configured in Homestead Settings.");
        setUploadingPhoto(false);
        return;
      }

      const blob = await hs.blobs.upload(selectedUploadFile);
      const extracted = await hs.ai.extract<{ items?: { item: string; quantity?: string }[] }>({
        tier: "vision",
        blobs: [blob.path],
        system:
          "You read photos of handwritten or printed grocery lists. Extract each grocery item name and optional quantity. Ignore checkmarks or stray marks.",
        prompt: "Extract all grocery items from this image.",
        schema: {
          type: "object",
          required: ["items"],
          properties: {
            items: {
              type: "array",
              items: {
                type: "object",
                required: ["item"],
                properties: {
                  item: { type: "string" },
                  quantity: { type: "string" },
                },
              },
            },
          },
        },
        max_tokens: 900,
      });

      const rows = Array.isArray(extracted?.data?.items) ? extracted.data.items : [];
      const targetStore = uploadStoreValue === NO_STORE_VALUE ? "" : uploadStoreValue;
      const addedRecords: GroceryItemRecord[] = [];
      for (const row of rows) {
        const name = typeof row.item === "string" ? row.item.trim() : "";
        if (!name) continue;
        const body: Record<string, any> = { item: name, checked: false };
        if (typeof row.quantity === "string" && row.quantity.trim()) {
          body.quantity = row.quantity.trim();
        }
        if (targetStore && storesRef.current.has(targetStore)) {
          body.store = targetStore;
        }
        const created = await hs.records.create<GroceryItemData>("grocery_items", body);
        markLocalTouch(created.path);
        addedRecords.push(created);
      }

      if (addedRecords.length > 0) {
        setItemsMap((cur) => {
          const next = new Map(cur);
          for (const rec of addedRecords) next.set(rec.path, rec);
          return next;
        });
      }

      if (addedRecords.length === 0) {
        setUploadStatus("No grocery items were found in that photo.");
        setUploadingPhoto(false);
        return;
      }

      resetUploadDialog();
      setUploadOpen(false);
      toast.success(
        `Added ${addedRecords.length} ${addedRecords.length === 1 ? "item" : "items"} from photo`,
      );
    } catch (err: any) {
      setUploadStatus(err?.message || "Could not read grocery items from photo.");
      setUploadingPhoto(false);
    }
  };

  const renderItemRow = (record: GroceryItemRecord) => {
    const isBusy = busyPaths.has(record.path);
    const isChecked = Boolean(record.checked);
    return (
      <li
        key={record.path}
        className="flex items-start justify-between gap-3 px-4 py-3 transition-colors hover:bg-muted/40"
      >
        <label className="flex min-w-0 flex-1 cursor-pointer items-start gap-3">
          <Checkbox
            checked={isChecked}
            disabled={isBusy}
            onCheckedChange={(val) => handleToggleItem(record, val === true)}
            className="mt-0.5 size-5"
          />
          <div className="min-w-0 flex-1 space-y-0.5">
            <div className="flex flex-wrap items-center gap-2">
              <span
                className={cn(
                  "break-words text-sm font-medium leading-snug",
                  isChecked && "text-muted-foreground line-through",
                )}
              >
                {record.item}
              </span>
              {record.quantity && (
                <span className="text-xs text-muted-foreground">{record.quantity}</span>
              )}
              {record.aisle && (
                <Badge variant="secondary" className="px-2 py-0 text-[11px] font-medium">
                  {sectionLabel(record.aisle)}
                </Badge>
              )}
            </div>
            {record.notes && (
              <p className="text-xs text-muted-foreground">{record.notes}</p>
            )}
          </div>
        </label>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          disabled={isBusy}
          aria-label={`Remove ${record.item}`}
          onClick={() => handleRemoveItem(record)}
          className="h-8 shrink-0 px-2 text-muted-foreground hover:text-destructive"
        >
          <X className="size-4" />
          <span className="sr-only sm:not-sr-only sm:ml-1">Remove</span>
        </Button>
      </li>
    );
  };

  return (
    <div className="min-h-screen bg-background text-foreground">
      <main className="mx-auto max-w-3xl space-y-5 px-4 py-6 sm:px-6 sm:py-8">
        {/* Header */}
        <header className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <h1 className="text-2xl font-semibold tracking-tight text-foreground">Groceries</h1>
            {totalCount > 0 && (
              <Badge variant="secondary" className="tabular-nums">
                {remainingCount} left
              </Badge>
            )}
          </div>

          <div className="flex items-center gap-2">
            <Badge
              variant="outline"
              className={cn(
                "gap-1.5 border-border bg-card font-normal text-muted-foreground",
                (!offlineStatus.online || offlineStatus.pending > 0) && "cursor-pointer",
              )}
              onClick={() => {
                if (hs?.offline && offlineStatus.pending > 0) {
                  hs.offline.sync().catch(() => {});
                }
              }}
            >
              <span
                className={cn(
                  "size-2 rounded-full",
                  offlineStatus.syncing
                    ? "bg-ok animate-pulse"
                    : !offlineStatus.online
                      ? "bg-warn-ink"
                      : liveStatus === "on"
                        ? "bg-ok"
                        : "bg-warn-ink animate-pulse",
                )}
              />
              {offlineStatus.syncing
                ? offlineStatus.pending > 0
                  ? `Syncing ${offlineStatus.pending}…`
                  : "Syncing…"
                : !offlineStatus.online
                  ? offlineStatus.pending > 0
                    ? `Offline · ${offlineStatus.pending} queued`
                    : "Offline"
                  : offlineStatus.pending > 0
                    ? `${offlineStatus.pending} queued`
                    : liveStatus === "on"
                      ? "Live sync on"
                      : "Reconnecting…"}
            </Badge>

            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button variant="outline" size="icon" aria-label="More actions">
                  <MoreHorizontal className="size-4" />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-52">
                <DropdownMenuItem
                  onClick={() => {
                    setStorePanelOpen(true);
                    window.setTimeout(() => newStoreInputRef.current?.focus(), 50);
                  }}
                >
                  <Store className="size-4" />
                  Manage stores
                </DropdownMenuItem>
                <DropdownMenuItem
                  disabled={isSorting || totalCount === 0}
                  onClick={handleSortBySection}
                >
                  <Sparkles className="size-4" />
                  {isSorting ? "Sorting by section…" : "Sort by section"}
                </DropdownMenuItem>
                <DropdownMenuItem onClick={handleOpenUploadDialog}>
                  <Camera className="size-4" />
                  Upload list photo
                </DropdownMenuItem>
                <DropdownMenuSeparator />
                <DropdownMenuItem
                  variant="destructive"
                  disabled={totalCount === 0}
                  onClick={handleNewListRequest}
                >
                  <Trash2 className="size-4" />
                  New list (clear all)
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          </div>
        </header>

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        {/* Manage Stores Panel */}
        {storePanelOpen && (
          <Card>
            <CardHeader className="flex flex-row items-center justify-between space-y-0 pb-3">
              <CardTitle className="text-base">Manage Stores</CardTitle>
              <Button variant="outline" size="sm" onClick={() => setStorePanelOpen(false)}>
                Done
              </Button>
            </CardHeader>
            <CardContent className="space-y-4">
              <form onSubmit={handleAddStore} className="flex flex-col gap-3 sm:flex-row sm:items-end">
                <div className="flex-1 space-y-1.5">
                  <Label htmlFor="new-store-name">New store</Label>
                  <Input
                    ref={newStoreInputRef}
                    id="new-store-name"
                    value={newStoreName}
                    onChange={(e) => setNewStoreName(e.target.value)}
                    placeholder="e.g. Trader Joe's, Costco…"
                    autoComplete="off"
                    required
                  />
                </div>
                <Button type="submit" disabled={addingStore || !newStoreName.trim()}>
                  <Plus className="size-4" />
                  Add store
                </Button>
              </form>

              {sortedStores.length === 0 ? (
                <p className="text-sm text-muted-foreground">
                  No stores yet. Add your favorite stores to group your list.
                </p>
              ) : (
                <ul className="divide-y divide-border overflow-hidden rounded-lg border border-border">
                  {sortedStores.map((st, idx) => {
                    const isDefault = defaultStorePath === st.path;
                    return (
                      <li
                        key={st.path}
                        className="flex flex-wrap items-center justify-between gap-2 bg-card px-3.5 py-2.5"
                      >
                        <span className="font-medium text-foreground">{st.name}</span>
                        <div className="flex items-center gap-1.5">
                          <Button
                            type="button"
                            size="sm"
                            variant={isDefault ? "secondary" : "outline"}
                            aria-pressed={isDefault}
                            onClick={() => handleToggleDefaultStore(st)}
                            className={cn(
                              isDefault && "border-primary bg-accent text-accent-foreground",
                            )}
                          >
                            <Star
                              className={cn("size-3.5", isDefault && "fill-current")}
                            />
                            Default
                          </Button>
                          <Button
                            type="button"
                            size="icon"
                            variant="outline"
                            className="size-8"
                            aria-label={`Move ${st.name} up`}
                            disabled={idx === 0}
                            onClick={() => handleSwapStoreOrder(sortedStores[idx - 1], st)}
                          >
                            <ArrowUp className="size-3.5" />
                          </Button>
                          <Button
                            type="button"
                            size="icon"
                            variant="outline"
                            className="size-8"
                            aria-label={`Move ${st.name} down`}
                            disabled={idx === sortedStores.length - 1}
                            onClick={() => handleSwapStoreOrder(st, sortedStores[idx + 1])}
                          >
                            <ArrowDown className="size-3.5" />
                          </Button>
                          <Button
                            type="button"
                            size="sm"
                            variant="ghost"
                            className="h-8 text-destructive hover:bg-danger-soft hover:text-destructive"
                            onClick={() => handleDeleteStoreRequest(st)}
                          >
                            Delete
                          </Button>
                        </div>
                      </li>
                    );
                  })}
                </ul>
              )}
            </CardContent>
          </Card>
        )}

        {/* Add Grocery Item Card */}
        <Card>
          <CardContent className="pt-5">
            <form onSubmit={handleAddItem} className="space-y-3.5">
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                <div className="space-y-1.5 sm:col-span-2">
                  <Label htmlFor="grocery-item-input">Item</Label>
                  <Input
                    ref={itemInputRef}
                    id="grocery-item-input"
                    value={itemText}
                    onChange={(e) => setItemText(e.target.value)}
                    placeholder="Milk, apples, sourdough…"
                    autoComplete="off"
                    required
                  />
                </div>
                <div className="space-y-1.5">
                  <Label htmlFor="grocery-store-select">Store</Label>
                  <Select
                    value={currentSelectedStore || NO_STORE_VALUE}
                    onValueChange={(val) =>
                      setUserPickedStore(val === NO_STORE_VALUE ? "" : val)
                    }
                  >
                    <SelectTrigger id="grocery-store-select" className="w-full">
                      <SelectValue placeholder="No Store" />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={NO_STORE_VALUE}>No Store</SelectItem>
                      {sortedStores.map((st) => (
                        <SelectItem key={st.path} value={st.path}>
                          {st.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
              </div>

              {showDetails && (
                <div className="grid grid-cols-1 gap-3 pt-1 sm:grid-cols-4">
                  <div className="space-y-1.5">
                    <Label htmlFor="grocery-quantity">Quantity</Label>
                    <Input
                      id="grocery-quantity"
                      value={quantityText}
                      onChange={(e) => setQuantityText(e.target.value)}
                      placeholder="e.g. 2 gal"
                      autoComplete="off"
                    />
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="grocery-section">Section</Label>
                    <Select value={aisleValue} onValueChange={setAisleValue}>
                      <SelectTrigger id="grocery-section" className="w-full">
                        <SelectValue placeholder="Auto" />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value={AUTO_SECTION_VALUE}>Auto</SelectItem>
                        {STORE_SECTIONS.map((sec) => (
                          <SelectItem key={sec.id} value={sec.label}>
                            {sec.label}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                  <div className="space-y-1.5 sm:col-span-2">
                    <Label htmlFor="grocery-notes">Notes</Label>
                    <Input
                      id="grocery-notes"
                      value={notesText}
                      onChange={(e) => setNotesText(e.target.value)}
                      placeholder="e.g. organic, ripe…"
                      autoComplete="off"
                    />
                  </div>
                </div>
              )}

              <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
                <div className="flex items-center gap-2">
                  <Button type="submit" disabled={addingItem || !itemText.trim() || !hs}>
                    <Plus className="size-4" />
                    Add to list
                  </Button>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    aria-expanded={showDetails}
                    onClick={() => setShowDetails((v) => !v)}
                  >
                    {showDetails ? (
                      <>
                        <ChevronUp className="size-3.5" />
                        Details
                      </>
                    ) : (
                      <>
                        <ChevronDown className="size-3.5" />
                        Details
                      </>
                    )}
                  </Button>
                </div>
                {isSorting && (
                  <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground">
                    <Sparkles className="size-3.5 animate-pulse text-primary" />
                    Sorting items into store sections…
                  </span>
                )}
              </div>
            </form>
          </CardContent>
        </Card>

        {/* Store Groups */}
        {loading ? (
          <Card>
            <CardContent className="space-y-3 py-6">
              <Skeleton className="h-5 w-36" />
              <Skeleton className="h-11 w-full" />
              <Skeleton className="h-11 w-full" />
              <Skeleton className="h-11 w-full" />
            </CardContent>
          </Card>
        ) : storeGroups.length === 0 ? (
          <EmptyState
            icon={<ShoppingCart className="size-6 text-muted-foreground" />}
            title="Nothing on the list yet"
            detail="Add your first item above, or upload a photo of a handwritten list from the menu."
          />
        ) : (
          <div className="space-y-6">
            {storeGroups.map((group) => {
              const key = group.store ? group.store.path : "__none__";
              const storeName = group.store ? group.store.name : "No Store";
              const active = sortItems(group.items.filter((r) => !r.checked));
              const checked = sortItems(group.items.filter((r) => r.checked));
              const hasSections = active.some((r) => Boolean(r.aisle && r.aisle.trim()));

              // Group active items by section heading when hasSections is true
              const activeRows: React.ReactNode[] = [];
              let lastHeading: string | null = null;
              for (const rec of active) {
                if (hasSections) {
                  const headingText =
                    rec.aisle && rec.aisle.trim() ? sectionLabel(rec.aisle) : "Unsorted";
                  if (headingText !== lastHeading) {
                    lastHeading = headingText;
                    activeRows.push(
                      <li
                        key={`sec-${headingText}`}
                        className="bg-muted/60 px-4 py-1.5 text-[11px] font-semibold uppercase tracking-wider text-muted-foreground"
                      >
                        {headingText}
                      </li>,
                    );
                  }
                }
                activeRows.push(renderItemRow(rec));
              }

              return (
                <section key={key} className="space-y-2.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <h2 className="text-base font-semibold tracking-tight text-foreground">
                        {storeName}
                      </h2>
                      <Badge variant="secondary" className="tabular-nums text-xs">
                        {checked.length}/{group.items.length}
                      </Badge>
                    </div>
                    {checked.length > 0 && (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        disabled={clearingStoreKey === key}
                        onClick={() => handleClearChecked(group, checked)}
                        className="h-8 border-danger-line text-destructive hover:bg-danger-soft hover:text-destructive"
                      >
                        Clear checked ({checked.length})
                      </Button>
                    )}
                  </div>

                  {active.length > 0 && (
                    <Card className="overflow-hidden py-0">
                      <ul className="divide-y divide-border">{activeRows}</ul>
                    </Card>
                  )}

                  {checked.length > 0 && (
                    <Card className="overflow-hidden py-0 opacity-85">
                      <ul className="divide-y divide-border">
                        <li className="bg-muted/60 px-4 py-1.5 text-[11px] font-semibold uppercase tracking-wider text-muted-foreground">
                          In the cart ({checked.length})
                        </li>
                        {checked.map(renderItemRow)}
                      </ul>
                    </Card>
                  )}
                </section>
              );
            })}
          </div>
        )}
      </main>

      {/* Upload Grocery List Photo Dialog */}
      <Dialog
        open={uploadOpen}
        onOpenChange={(open) => {
          if (!open) resetUploadDialog();
          setUploadOpen(open);
        }}
      >
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>Upload Grocery List Photo</DialogTitle>
            <DialogDescription>
              Choose a photo of a handwritten or printed grocery list to extract items with AI.
            </DialogDescription>
          </DialogHeader>

          <div className="space-y-4 py-1">
            <div className="space-y-1.5">
              <Label htmlFor="upload-photo-file">Photo (max 20 MB)</Label>
              <Input
                ref={uploadFileInputRef}
                id="upload-photo-file"
                type="file"
                accept="image/*"
                onChange={handleUploadFileChange}
              />
            </div>

            {uploadPreviewUrl && (
              <div className="overflow-hidden rounded-lg border border-border bg-muted/40 p-2 text-center">
                <img
                  src={uploadPreviewUrl}
                  alt="Selected grocery list preview"
                  className="mx-auto max-h-56 w-auto rounded object-contain"
                />
              </div>
            )}

            <div className="space-y-1.5">
              <Label htmlFor="upload-store-select">Add extracted items to store</Label>
              <Select value={uploadStoreValue} onValueChange={setUploadStoreValue}>
                <SelectTrigger id="upload-store-select" className="w-full">
                  <SelectValue placeholder="No Store" />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={NO_STORE_VALUE}>No Store</SelectItem>
                  {sortedStores.map((st) => (
                    <SelectItem key={st.path} value={st.path}>
                      {st.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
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
              onClick={() => {
                resetUploadDialog();
                setUploadOpen(false);
              }}
            >
              Cancel
            </Button>
            <Button
              type="button"
              disabled={!selectedUploadFile || uploadingPhoto}
              onClick={handleUploadPhotoSubmit}
            >
              <Sparkles className="size-4" />
              {uploadingPhoto ? "Extracting…" : "Extract & add items"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Confirm Dialog */}
      <Dialog
        open={Boolean(confirmState)}
        onOpenChange={(open) => {
          if (!open && !confirmBusy) setConfirmState(null);
        }}
      >
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>{confirmState?.title || "Are you sure?"}</DialogTitle>
            <DialogDescription>{confirmState?.message}</DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              disabled={confirmBusy}
              onClick={() => setConfirmState(null)}
            >
              Cancel
            </Button>
            <Button
              type="button"
              variant="destructive"
              disabled={confirmBusy}
              onClick={async () => {
                if (!confirmState) return;
                setConfirmBusy(true);
                try {
                  await confirmState.onConfirm();
                  setConfirmState(null);
                } catch (err: any) {
                  setError(err?.message || "Action failed.");
                } finally {
                  setConfirmBusy(false);
                }
              }}
            >
              {confirmState?.confirmLabel || "Confirm"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Confetti Layer */}
      {confettiActive && (
        <div
          className="pointer-events-none fixed inset-0 z-50 overflow-hidden"
          aria-hidden="true"
        >
          {Array.from({ length: 42 }).map((_, i) => (
            <span
              key={i}
              className="grocery-confetti-piece"
              style={{
                left: `${(i * 2.4 + (i % 5) * 1.1) % 100}%`,
                backgroundColor: CONFETTI_COLORS[i % CONFETTI_COLORS.length],
                animationDelay: `${(i % 7) * 55}ms`,
              }}
            />
          ))}
        </div>
      )}

      <Toaster position="bottom-right" />
    </div>
  );
}

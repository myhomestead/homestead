// Shared family grocery list with multiple stores, walking-order sections,
// batch AI sorting, photo-to-list vision import, household notifications,
// live sync with change narration, undo toasts, and store completion confetti.
import { connect } from "/_homestead/sdk.js";

const hs = await connect();

const STORE_SECTIONS = [
  { id: "produce", label: "Produce", description: "Fresh fruit, vegetables, fresh herbs, salad." },
  { id: "bakery", label: "Bakery", description: "Bread, rolls, bagels, tortillas, cakes, pastries." },
  { id: "deli", label: "Deli", description: "Sliced deli meat and cheese, prepared meals, hummus, fresh dips." },
  { id: "meat-seafood", label: "Meat & Seafood", description: "Raw meat, poultry, fish, shellfish, bacon, sausage." },
  { id: "dairy-eggs", label: "Dairy & Eggs", description: "Milk, cheese, yogurt, butter, cream, eggs, refrigerated milk alternatives." },
  { id: "frozen", label: "Frozen", description: "Frozen meals, frozen vegetables and fruit, ice cream, frozen pizza." },
  { id: "pantry", label: "Pantry", description: "Canned and jarred food, pasta, rice, grains, cereal, baking supplies, oils, spices, sauces, condiments." },
  { id: "snacks", label: "Snacks", description: "Chips, crackers, cookies, candy, nuts, granola bars." },
  { id: "beverages", label: "Beverages", description: "Water, soda, juice, coffee, tea, beer, wine." },
  { id: "household", label: "Household", description: "Cleaning supplies, paper towels, toilet paper, laundry, trash bags, foil, batteries." },
  { id: "personal-care", label: "Personal Care", description: "Soap, shampoo, toothpaste, deodorant, medicine, vitamins, first aid." },
  { id: "baby", label: "Baby", description: "Diapers, wipes, formula, baby food." },
  { id: "pets", label: "Pets", description: "Pet food, treats, litter." },
  { id: "other", label: "Other", description: "Anything that fits none of the other sections." },
];

const SECTION_BY_KEY = new Map();
const SECTION_RANK = new Map();
STORE_SECTIONS.forEach((sec, idx) => {
  SECTION_BY_KEY.set(sec.id, sec);
  SECTION_BY_KEY.set(sec.label.toLowerCase(), sec);
  SECTION_RANK.set(sec.id, idx);
  SECTION_RANK.set(sec.label.toLowerCase(), idx);
});
SECTION_BY_KEY.set("dairy", STORE_SECTIONS[4]);
SECTION_RANK.set("dairy", 4);

const MAX_IMAGE_BYTES = 20 * 1024 * 1024;
const CONFETTI_COLORS = ["#1F6F5C", "#E07A5F", "#F2CC8F", "#3D405B", "#81B29A"];

function findSection(aisle) {
  if (!aisle || typeof aisle !== "string") return null;
  const key = aisle.trim().toLowerCase();
  return SECTION_BY_KEY.get(key) || null;
}

function sectionRank(aisle) {
  if (!aisle || typeof aisle !== "string" || !aisle.trim()) return -1;
  const key = aisle.trim().toLowerCase();
  if (SECTION_RANK.has(key)) return SECTION_RANK.get(key);
  return STORE_SECTIONS.length;
}

function sectionLabel(aisle) {
  const sec = findSection(aisle);
  return sec ? sec.label : (aisle || "").trim();
}

// DOM references
const remainingPill = document.getElementById("remaining-pill");
const liveStatusEl = document.getElementById("live-status");
const menuBtn = document.getElementById("menu-btn");
const actionsMenu = document.getElementById("actions-menu");
const actionManageStores = document.getElementById("action-manage-stores");
const actionSortSections = document.getElementById("action-sort-sections");
const actionUploadPhoto = document.getElementById("action-upload-photo");
const actionNotify = document.getElementById("action-notify");
const actionNewList = document.getElementById("action-new-list");

const storePanel = document.getElementById("store-panel");
const closeStorePanelBtn = document.getElementById("close-store-panel");
const addStoreForm = document.getElementById("add-store-form");
const newStoreInput = document.getElementById("new-store-name");
const storesListEl = document.getElementById("stores-list");
const storesEmptyEl = document.getElementById("stores-empty");

const addForm = document.getElementById("add");
const itemInput = document.getElementById("item");
const storeSelect = document.getElementById("store-select");
const moreFields = document.getElementById("more-fields");
const toggleDetailsBtn = document.getElementById("toggle-details");
const quantityInput = document.getElementById("quantity");
const aisleSelect = document.getElementById("aisle");
const notesInput = document.getElementById("notes");
const errorEl = document.getElementById("error");

const groupsEl = document.getElementById("groups");
const emptyEl = document.getElementById("empty");

const uploadDialog = document.getElementById("upload-dialog");
const uploadCloseBtn = document.getElementById("upload-close");
const uploadCancelBtn = document.getElementById("upload-cancel");
const uploadFileInput = document.getElementById("upload-file");
const uploadPreview = document.getElementById("upload-preview");
const uploadStoreSelect = document.getElementById("upload-store-select");
const uploadStatusEl = document.getElementById("upload-status");
const uploadSubmitBtn = document.getElementById("upload-submit");

const confirmDialog = document.getElementById("confirm-dialog");
const confirmTitleEl = document.getElementById("confirm-title");
const confirmMessageEl = document.getElementById("confirm-message");
const confirmCancelBtn = document.getElementById("confirm-cancel");
const confirmOkBtn = document.getElementById("confirm-ok");

const toastRegion = document.getElementById("toast-region");
const confettiLayer = document.getElementById("confetti-layer");

// Populate section dropdown
for (const sec of STORE_SECTIONS) {
  const opt = document.createElement("option");
  opt.value = sec.label;
  opt.textContent = sec.label;
  aisleSelect.append(opt);
}

// App state
const itemsByPath = new Map();
const storesByPath = new Map();
const localTouchAt = new Map();
const prevStoreUnchecked = new Map();

let defaultStorePath = "";
let userPickedStore = null; // null = follow defaultStorePath; "" = explicit No Store
let selectedUploadFile = null;
let uploadPreviewUrl = null;
let isSorting = false;
let isNotifying = false;
let confirmAction = null;

// Remote change toast batching
let pendingRemoteDescriptions = [];
let remoteToastTimer = null;

function markLocalTouch(path) {
  if (!path) return;
  localTouchAt.set(path, Date.now());
}

function wasTouchedLocally(path) {
  const ts = localTouchAt.get(path);
  if (!ts) return false;
  if (Date.now() - ts < 4000) return true;
  localTouchAt.delete(path);
  return false;
}

function showToast(message, options = {}) {
  const { undo, celebrate, durationMs = undo ? 6000 : 3600 } = options;
  const el = document.createElement("div");
  el.className = celebrate ? "toast toast-celebrate" : "toast";

  const text = document.createElement("span");
  text.textContent = message;
  el.append(text);

  let dismissed = false;
  const dismiss = () => {
    if (dismissed) return;
    dismissed = true;
    el.remove();
  };

  if (typeof undo === "function") {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "toast-undo-btn";
    btn.textContent = "Undo";
    btn.addEventListener("click", async () => {
      dismiss();
      try {
        await undo();
      } catch (err) {
        showToast(err.message || "Could not undo.");
      }
    });
    el.append(btn);
  }

  toastRegion.append(el);
  window.setTimeout(dismiss, durationMs);
}

function queueRemoteChangeToast(description) {
  if (!description) return;
  pendingRemoteDescriptions.push(description);
  if (remoteToastTimer) return;
  remoteToastTimer = window.setTimeout(() => {
    const batch = pendingRemoteDescriptions;
    pendingRemoteDescriptions = [];
    remoteToastTimer = null;
    if (batch.length === 1) {
      showToast(batch[0]);
    } else if (batch.length > 1) {
      showToast(`${batch.length} updates to the grocery list`);
    }
  }, 450);
}

function launchConfetti() {
  confettiLayer.replaceChildren();
  for (let i = 0; i < 42; i += 1) {
    const piece = document.createElement("span");
    piece.className = "confetti-piece";
    piece.style.left = `${(i * 2.4 + (i % 5) * 1.1) % 100}%`;
    piece.style.backgroundColor = CONFETTI_COLORS[i % CONFETTI_COLORS.length];
    piece.style.animationDelay = `${(i % 7) * 55}ms`;
    confettiLayer.append(piece);
  }
  window.setTimeout(() => {
    confettiLayer.replaceChildren();
  }, 2400);
}

function openConfirm({ title, message, confirmLabel = "Confirm", onConfirm }) {
  confirmTitleEl.textContent = title;
  confirmMessageEl.textContent = message;
  confirmOkBtn.textContent = confirmLabel;
  confirmAction = onConfirm;
  if (typeof confirmDialog.showModal === "function") {
    confirmDialog.showModal();
  }
}

confirmCancelBtn.addEventListener("click", () => {
  confirmAction = null;
  confirmDialog.close();
});

confirmOkBtn.addEventListener("click", async () => {
  const fn = confirmAction;
  confirmAction = null;
  confirmDialog.close();
  if (typeof fn === "function") {
    try {
      await fn();
    } catch (err) {
      errorEl.textContent = err.message || "Action failed.";
    }
  }
});

// Dropdown menu
function closeMenu() {
  actionsMenu.hidden = true;
  menuBtn.setAttribute("aria-expanded", "false");
}

menuBtn.addEventListener("click", (ev) => {
  ev.stopPropagation();
  const nextOpen = actionsMenu.hidden;
  actionsMenu.hidden = !nextOpen;
  menuBtn.setAttribute("aria-expanded", String(nextOpen));
});

document.addEventListener("click", (ev) => {
  if (!actionsMenu.hidden && !actionsMenu.contains(ev.target) && ev.target !== menuBtn) {
    closeMenu();
  }
});

document.addEventListener("keydown", (ev) => {
  if (ev.key === "Escape" && !actionsMenu.hidden) {
    closeMenu();
    menuBtn.focus();
  }
});

toggleDetailsBtn.addEventListener("click", () => {
  const nextOpen = moreFields.hidden;
  moreFields.hidden = !nextOpen;
  toggleDetailsBtn.setAttribute("aria-expanded", String(nextOpen));
  toggleDetailsBtn.textContent = nextOpen ? "− Details" : "+ Details";
});

// Store helpers
function sortedStores() {
  return [...storesByPath.values()].sort((a, b) => {
    const orderA = typeof a.sort_order === "number" ? a.sort_order : Number.MAX_SAFE_INTEGER;
    const orderB = typeof b.sort_order === "number" ? b.sort_order : Number.MAX_SAFE_INTEGER;
    if (orderA !== orderB) return orderA - orderB;
    return String(a.name || "").localeCompare(String(b.name || ""));
  });
}

function effectiveDefaultStore() {
  return defaultStorePath && storesByPath.has(defaultStorePath) ? defaultStorePath : "";
}

function currentSelectedStore() {
  if (userPickedStore === null) return effectiveDefaultStore();
  if (userPickedStore === "") return "";
  return storesByPath.has(userPickedStore) ? userPickedStore : effectiveDefaultStore();
}

function syncStoreSelects() {
  const stores = sortedStores();
  const selected = currentSelectedStore();
  for (const sel of [storeSelect, uploadStoreSelect]) {
    const prev = sel === uploadStoreSelect && sel.value && storesByPath.has(sel.value)
      ? sel.value
      : selected;
    const opts = [];
    const none = document.createElement("option");
    none.value = "";
    none.textContent = "No Store";
    opts.push(none);
    for (const st of stores) {
      const opt = document.createElement("option");
      opt.value = st.path;
      opt.textContent = st.name;
      opts.push(opt);
    }
    sel.replaceChildren(...opts);
    sel.value = prev;
  }
}

storeSelect.addEventListener("change", () => {
  userPickedStore = storeSelect.value;
});

function sortItems(records) {
  return records.sort((a, b) => {
    const rankA = sectionRank(a.aisle);
    const rankB = sectionRank(b.aisle);
    if (rankA !== rankB) return rankA - rankB;
    const aisleA = sectionLabel(a.aisle).toLowerCase();
    const aisleB = sectionLabel(b.aisle).toLowerCase();
    if (aisleA !== aisleB) return aisleA.localeCompare(aisleB);
    return String(a.create_time || "").localeCompare(String(b.create_time || ""));
  });
}

function buildStoreGroups() {
  const stores = sortedStores();
  const byStore = new Map();
  for (const st of stores) {
    byStore.set(st.path, { store: st, items: [] });
  }
  const unassigned = [];
  for (const rec of itemsByPath.values()) {
    if (rec.store && byStore.has(rec.store)) {
      byStore.get(rec.store).items.push(rec);
    } else {
      unassigned.push(rec);
    }
  }

  const groups = [];
  for (const group of byStore.values()) {
    if (group.items.length > 0) {
      groups.push(group);
    }
  }
  if (unassigned.length > 0) {
    groups.push({ store: null, items: unassigned });
  }
  return groups;
}

function checkStoreCelebrations(groups) {
  const activeKeys = new Set();
  for (const group of groups) {
    const key = group.store ? group.store.path : "__none__";
    activeKeys.add(key);
    const unchecked = group.items.filter((r) => !r.checked).length;
    const checked = group.items.length - unchecked;
    const prev = prevStoreUnchecked.get(key);
    if (typeof prev === "number" && prev > 0 && unchecked === 0 && checked > 0) {
      const label = group.store ? group.store.name : "Grocery list";
      showToast(`${label} complete! Every item checked off.`, { celebrate: true, durationMs: 4500 });
      launchConfetti();
    }
    prevStoreUnchecked.set(key, unchecked);
  }
  for (const key of [...prevStoreUnchecked.keys()]) {
    if (!activeKeys.has(key)) prevStoreUnchecked.delete(key);
  }
}

function renderStoreManagement() {
  const stores = sortedStores();
  storesListEl.hidden = stores.length === 0;
  storesEmptyEl.hidden = stores.length > 0;

  const rows = stores.map((st, idx) => {
    const li = document.createElement("li");
    const nameEl = document.createElement("span");
    nameEl.className = "item-name";
    nameEl.textContent = st.name;

    const actions = document.createElement("div");
    actions.className = "store-row-actions";

    const isDefault = defaultStorePath === st.path;
    const starBtn = document.createElement("button");
    starBtn.type = "button";
    starBtn.className = isDefault ? "hs-btn star-btn is-default" : "hs-btn star-btn";
    starBtn.textContent = isDefault ? "★ Default" : "☆ Default";
    starBtn.setAttribute("aria-pressed", String(isDefault));
    starBtn.addEventListener("click", async () => {
      const next = isDefault ? "" : st.path;
      try {
        await hs.state.update({ default_store: next });
        defaultStorePath = next;
        syncStoreSelects();
        renderStoreManagement();
        showToast(next ? `${st.name} set as default store` : "Default store cleared");
      } catch (err) {
        errorEl.textContent = err.message || "Could not update default store.";
      }
    });

    const upBtn = document.createElement("button");
    upBtn.type = "button";
    upBtn.className = "hs-btn small-btn";
    upBtn.textContent = "↑";
    upBtn.setAttribute("aria-label", `Move ${st.name} up`);
    upBtn.disabled = idx === 0;
    upBtn.addEventListener("click", () => swapStoreOrder(stores[idx - 1], st));

    const downBtn = document.createElement("button");
    downBtn.type = "button";
    downBtn.className = "hs-btn small-btn";
    downBtn.textContent = "↓";
    downBtn.setAttribute("aria-label", `Move ${st.name} down`);
    downBtn.disabled = idx === stores.length - 1;
    downBtn.addEventListener("click", () => swapStoreOrder(st, stores[idx + 1]));

    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "hs-btn hs-btn-danger small-btn";
    delBtn.textContent = "Delete";
    delBtn.addEventListener("click", () => {
      const assignedCount = [...itemsByPath.values()].filter((r) => r.store === st.path).length;
      const msg = assignedCount > 0
        ? `Deleting ${st.name} will also delete ${assignedCount} ${assignedCount === 1 ? "item" : "items"} assigned to it.`
        : `Delete ${st.name}?`;
      openConfirm({
        title: "Delete store?",
        message: msg,
        confirmLabel: "Delete store",
        onConfirm: () => deleteStoreAndItems(st),
      });
    });

    actions.append(starBtn, upBtn, downBtn, delBtn);
    li.append(nameEl, actions);
    return li;
  });

  storesListEl.replaceChildren(...rows);
}

async function swapStoreOrder(first, second) {
  const orderFirst = typeof first.sort_order === "number" ? first.sort_order : 0;
  const orderSecond = typeof second.sort_order === "number" ? second.sort_order : orderFirst + 1;
  const nextFirst = orderSecond === orderFirst ? orderFirst + 1 : orderSecond;
  const nextSecond = orderFirst;
  markLocalTouch(first.path);
  markLocalTouch(second.path);
  const [u1, u2] = await Promise.all([
    hs.records.update(first.path, { sort_order: nextFirst }),
    hs.records.update(second.path, { sort_order: nextSecond }),
  ]);
  storesByPath.set(u1.path, u1);
  storesByPath.set(u2.path, u2);
  render();
}

async function deleteStoreAndItems(store) {
  const assigned = [...itemsByPath.values()].filter((r) => r.store === store.path);
  for (const item of assigned) {
    markLocalTouch(item.path);
    await hs.records.delete(item.path);
    itemsByPath.delete(item.path);
  }
  markLocalTouch(store.path);
  await hs.records.delete(store.path);
  storesByPath.delete(store.path);
  if (defaultStorePath === store.path) {
    defaultStorePath = "";
    await hs.state.update({ default_store: "" });
  }
  if (userPickedStore === store.path) {
    userPickedStore = null;
  }
  render();
  showToast(`Deleted ${store.name}`);
}

function itemPayloadFromRecord(rec) {
  const body = {
    item: rec.item,
    checked: Boolean(rec.checked),
  };
  if (rec.quantity) body.quantity = rec.quantity;
  if (rec.aisle) body.aisle = rec.aisle;
  if (rec.notes) body.notes = rec.notes;
  if (rec.store && storesByPath.has(rec.store)) body.store = rec.store;
  if (rec.checked && rec.checked_time) body.checked_time = rec.checked_time;
  return body;
}

function renderItemRow(record) {
  const box = document.createElement("input");
  box.type = "checkbox";
  box.className = "item-check";
  box.checked = Boolean(record.checked);
  box.addEventListener("change", async () => {
    box.disabled = true;
    errorEl.textContent = "";
    try {
      const nextChecked = box.checked;
      const patch = nextChecked
        ? { checked: true, checked_time: new Date().toISOString() }
        : { checked: false, checked_time: null };
      markLocalTouch(record.path);
      const updated = await hs.records.update(record.path, patch);
      itemsByPath.set(updated.path, updated);
      render();
    } catch (err) {
      box.checked = Boolean(record.checked);
      errorEl.textContent = err.message || "Could not update item.";
    } finally {
      box.disabled = false;
    }
  });

  const title = document.createElement("span");
  title.className = record.checked ? "item-name is-checked" : "item-name";
  title.textContent = record.item;

  const topRow = document.createElement("div");
  topRow.className = "item-top";
  topRow.append(title);

  if (record.quantity || record.aisle) {
    const meta = document.createElement("span");
    meta.className = "hs-row item-meta";
    if (record.quantity) {
      const qty = document.createElement("span");
      qty.className = "hs-muted";
      qty.textContent = record.quantity;
      meta.append(qty);
    }
    if (record.aisle) {
      const aisle = document.createElement("span");
      aisle.className = "hs-pill";
      aisle.textContent = sectionLabel(record.aisle);
      meta.append(aisle);
    }
    topRow.append(meta);
  }

  const body = document.createElement("div");
  body.className = "item-body";
  body.append(topRow);

  if (record.notes) {
    const notesEl = document.createElement("span");
    notesEl.className = "item-notes";
    notesEl.textContent = record.notes;
    body.append(notesEl);
  }

  const label = document.createElement("label");
  label.className = "item-label";
  label.append(box, body);

  const removeBtn = document.createElement("button");
  removeBtn.type = "button";
  removeBtn.className = "hs-btn remove-btn";
  removeBtn.setAttribute("aria-label", `Remove ${record.item}`);
  removeBtn.textContent = "Remove";
  removeBtn.addEventListener("click", async () => {
    removeBtn.disabled = true;
    errorEl.textContent = "";
    const snapshot = { ...record };
    try {
      markLocalTouch(record.path);
      await hs.records.delete(record.path);
      itemsByPath.delete(record.path);
      render();
      showToast(`Deleted ${snapshot.item}`, {
        undo: async () => {
          const restored = await hs.records.create("grocery_items", itemPayloadFromRecord(snapshot));
          markLocalTouch(restored.path);
          itemsByPath.set(restored.path, restored);
          render();
        },
      });
    } catch (err) {
      errorEl.textContent = err.message || "Could not remove item.";
      removeBtn.disabled = false;
    }
  });

  const li = document.createElement("li");
  li.append(label, removeBtn);
  return li;
}

function renderStoreGroup(group) {
  const section = document.createElement("section");
  section.className = "store-group";

  const active = sortItems(group.items.filter((r) => !r.checked));
  const checked = sortItems(group.items.filter((r) => r.checked));
  const storeName = group.store ? group.store.name : "No Store";

  const header = document.createElement("div");
  header.className = "store-header";

  const titleRow = document.createElement("div");
  titleRow.className = "store-title-row";
  const heading = document.createElement("h2");
  heading.textContent = storeName;
  const progress = document.createElement("span");
  progress.className = "hs-pill";
  progress.textContent = `${checked.length}/${group.items.length}`;
  titleRow.append(heading, progress);
  header.append(titleRow);

  if (checked.length > 0) {
    const clearBtn = document.createElement("button");
    clearBtn.type = "button";
    clearBtn.className = "hs-btn hs-btn-danger small-btn";
    clearBtn.textContent = `Clear checked (${checked.length})`;
    clearBtn.addEventListener("click", async () => {
      clearBtn.disabled = true;
      errorEl.textContent = "";
      const snapshots = checked.map((r) => ({ ...r }));
      const deleted = [];
      for (const rec of snapshots) {
        try {
          markLocalTouch(rec.path);
          await hs.records.delete(rec.path);
          itemsByPath.delete(rec.path);
          deleted.push(rec);
        } catch (err) {
          errorEl.textContent = err.message || "Could not clear some items.";
        }
      }
      render();
      if (deleted.length > 0) {
        const countText = deleted.length === 1 ? "1 item" : `${deleted.length} items`;
        showToast(`Cleared ${countText} from ${storeName}`, {
          undo: async () => {
            for (const rec of deleted) {
              const restored = await hs.records.create("grocery_items", itemPayloadFromRecord(rec));
              markLocalTouch(restored.path);
              itemsByPath.set(restored.path, restored);
            }
            render();
          },
        });
      }
    });
    header.append(clearBtn);
  }

  section.append(header);

  if (active.length > 0) {
    const list = document.createElement("ul");
    list.className = "hs-list";
    const hasSections = active.some((r) => Boolean(r.aisle && r.aisle.trim()));
    let lastHeading = null;
    for (const rec of active) {
      if (hasSections) {
        const headingText = rec.aisle && rec.aisle.trim() ? sectionLabel(rec.aisle) : "Unsorted";
        if (headingText !== lastHeading) {
          lastHeading = headingText;
          const sub = document.createElement("li");
          sub.className = "section-heading";
          sub.textContent = headingText;
          list.append(sub);
        }
      }
      list.append(renderItemRow(rec));
    }
    section.append(list);
  }

  if (checked.length > 0) {
    const checkedList = document.createElement("ul");
    checkedList.className = "hs-list";
    const sub = document.createElement("li");
    sub.className = "section-heading";
    sub.textContent = `In the cart (${checked.length})`;
    checkedList.append(sub);
    for (const rec of checked) {
      checkedList.append(renderItemRow(rec));
    }
    section.append(checkedList);
  }

  return section;
}

function render() {
  syncStoreSelects();
  renderStoreManagement();

  const all = [...itemsByPath.values()];
  const remaining = all.filter((r) => !r.checked).length;
  remainingPill.textContent = `${remaining} left`;
  remainingPill.hidden = all.length === 0;

  actionSortSections.disabled = isSorting || all.length === 0;
  actionSortSections.textContent = isSorting ? "Sorting by section…" : "Sort by section";
  actionNotify.disabled = isNotifying;
  actionNotify.textContent = isNotifying ? "Notifying household…" : "Notify household";
  actionNewList.disabled = all.length === 0;

  const groups = buildStoreGroups();
  checkStoreCelebrations(groups);

  groupsEl.replaceChildren(...groups.map(renderStoreGroup));
  groupsEl.hidden = groups.length === 0;
  emptyEl.hidden = groups.length > 0;
}

// Actions menu handlers
actionManageStores.addEventListener("click", () => {
  closeMenu();
  storePanel.hidden = false;
  newStoreInput.focus();
});

closeStorePanelBtn.addEventListener("click", () => {
  storePanel.hidden = true;
});

addStoreForm.addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const name = newStoreInput.value.trim();
  if (!name) return;
  errorEl.textContent = "";
  try {
    const created = await hs.records.create("stores", {
      name,
      sort_order: storesByPath.size,
    });
    markLocalTouch(created.path);
    storesByPath.set(created.path, created);
    newStoreInput.value = "";
    render();
    showToast(`Added store ${name}`);
  } catch (err) {
    errorEl.textContent = err.message || "Could not add store.";
  }
});

actionSortSections.addEventListener("click", async () => {
  closeMenu();
  if (isSorting) return;
  const items = [...itemsByPath.values()].filter((r) => r.item && r.item.trim());
  if (items.length === 0) return;

  isSorting = true;
  errorEl.textContent = "";
  render();
  try {
    const caps = await hs.ai.capabilities();
    if (!caps.available) {
      showToast("Sorting by section needs AI enabled in Homestead Settings.");
      return;
    }

    const sectionList = STORE_SECTIONS.map((s) => `${s.label}: ${s.description}`).join("\n");
    const itemLines = items.map((r, idx) => `${idx}: ${r.item.trim()}`).join("\n");
    const res = await hs.ai.generate({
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

    const assignments = Array.isArray(res.data && res.data.assignments) ? res.data.assignments : [];
    let changed = 0;
    for (const entry of assignments) {
      const rec = items[entry.index];
      if (!rec || typeof entry.section !== "string") continue;
      const label = sectionLabel(entry.section);
      if (label && sectionLabel(rec.aisle) !== label) {
        markLocalTouch(rec.path);
        const updated = await hs.records.update(rec.path, { aisle: label });
        itemsByPath.set(updated.path, updated);
        changed += 1;
      }
    }
    showToast(
      changed > 0
        ? `Sorted ${items.length} ${items.length === 1 ? "item" : "items"} (${changed} updated)`
        : "List is already sorted into sections",
    );
  } catch (err) {
    errorEl.textContent = err.message || "Could not sort items by section.";
  } finally {
    isSorting = false;
    render();
  }
});

actionNotify.addEventListener("click", async () => {
  closeMenu();
  if (isNotifying) return;
  isNotifying = true;
  errorEl.textContent = "";
  render();
  try {
    const people = await hs.records.listAll("people");
    const targets = people.map((p) => p.path).filter(Boolean);
    if (targets.length === 0) {
      showToast("No household members found to notify.");
      return;
    }
    const remaining = [...itemsByPath.values()].filter((r) => !r.checked).length;
    const msg = remaining > 0
      ? `The grocery list was updated (${remaining} ${remaining === 1 ? "item" : "items"} left).`
      : "The grocery list has been updated.";
    await hs.notify(targets, msg);
    showToast(`Notified ${targets.length} ${targets.length === 1 ? "person" : "people"}`);
  } catch (err) {
    errorEl.textContent = err.message || "Could not send notification.";
  } finally {
    isNotifying = false;
    render();
  }
});

actionNewList.addEventListener("click", () => {
  closeMenu();
  const count = itemsByPath.size;
  if (count === 0) return;
  openConfirm({
    title: "Start a new list?",
    message: `This will remove all ${count} ${count === 1 ? "item" : "items"} from the grocery list.`,
    confirmLabel: "Clear all items",
    onConfirm: async () => {
      const snapshots = [...itemsByPath.values()];
      for (const rec of snapshots) {
        markLocalTouch(rec.path);
        await hs.records.delete(rec.path);
        itemsByPath.delete(rec.path);
      }
      render();
      showToast("Started a new grocery list");
    },
  });
});

// Upload list photo dialog
function resetUploadDialog() {
  selectedUploadFile = null;
  uploadFileInput.value = "";
  uploadStatusEl.textContent = "";
  uploadSubmitBtn.disabled = true;
  if (uploadPreviewUrl) {
    URL.revokeObjectURL(uploadPreviewUrl);
    uploadPreviewUrl = null;
  }
  uploadPreview.hidden = true;
  uploadPreview.removeAttribute("src");
}

actionUploadPhoto.addEventListener("click", () => {
  closeMenu();
  resetUploadDialog();
  syncStoreSelects();
  if (typeof uploadDialog.showModal === "function") {
    uploadDialog.showModal();
  }
});

uploadCloseBtn.addEventListener("click", () => {
  resetUploadDialog();
  uploadDialog.close();
});

uploadCancelBtn.addEventListener("click", () => {
  resetUploadDialog();
  uploadDialog.close();
});

uploadFileInput.addEventListener("change", () => {
  const file = uploadFileInput.files && uploadFileInput.files[0];
  if (!file) {
    resetUploadDialog();
    return;
  }
  if (!file.type || !file.type.startsWith("image/")) {
    resetUploadDialog();
    uploadStatusEl.textContent = "Please choose an image file.";
    return;
  }
  if (file.size > MAX_IMAGE_BYTES) {
    resetUploadDialog();
    uploadStatusEl.textContent = "Image is too large (maximum 20 MB).";
    return;
  }
  if (uploadPreviewUrl) URL.revokeObjectURL(uploadPreviewUrl);
  selectedUploadFile = file;
  uploadPreviewUrl = URL.createObjectURL(file);
  uploadPreview.src = uploadPreviewUrl;
  uploadPreview.hidden = false;
  uploadStatusEl.textContent = "";
  uploadSubmitBtn.disabled = false;
});

uploadSubmitBtn.addEventListener("click", async () => {
  if (!selectedUploadFile) return;
  uploadSubmitBtn.disabled = true;
  uploadStatusEl.textContent = "Uploading photo and reading items…";
  try {
    const caps = await hs.ai.capabilities();
    if (!caps.available || (caps.tiers && caps.tiers.vision === false)) {
      uploadStatusEl.textContent = "Vision AI is not configured in Homestead Settings.";
      uploadSubmitBtn.disabled = false;
      return;
    }

    const blob = await hs.blobs.upload(selectedUploadFile);
    const extracted = await hs.ai.extract({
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

    const rows = Array.isArray(extracted.data && extracted.data.items) ? extracted.data.items : [];
    const targetStore = uploadStoreSelect.value;
    let added = 0;
    for (const row of rows) {
      const name = typeof row.item === "string" ? row.item.trim() : "";
      if (!name) continue;
      const body = { item: name, checked: false };
      if (typeof row.quantity === "string" && row.quantity.trim()) {
        body.quantity = row.quantity.trim();
      }
      if (targetStore && storesByPath.has(targetStore)) {
        body.store = targetStore;
      }
      const created = await hs.records.create("grocery_items", body);
      markLocalTouch(created.path);
      itemsByPath.set(created.path, created);
      added += 1;
    }

    render();
    if (added === 0) {
      uploadStatusEl.textContent = "No grocery items were found in that photo.";
      uploadSubmitBtn.disabled = false;
      return;
    }

    resetUploadDialog();
    uploadDialog.close();
    showToast(`Added ${added} ${added === 1 ? "item" : "items"} from photo`);
  } catch (err) {
    uploadStatusEl.textContent = err.message || "Could not read grocery items from photo.";
    uploadSubmitBtn.disabled = false;
  }
});

// Add grocery item form
addForm.addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const item = itemInput.value.trim();
  if (!item) return;
  errorEl.textContent = "";

  const body = { item, checked: false };
  const quantity = quantityInput.value.trim();
  const aisle = aisleSelect.value.trim();
  const notes = notesInput.value.trim();
  const store = currentSelectedStore();
  if (quantity) body.quantity = quantity;
  if (aisle) body.aisle = aisle;
  if (notes) body.notes = notes;
  if (store) body.store = store;

  try {
    const created = await hs.records.create("grocery_items", body);
    markLocalTouch(created.path);
    itemsByPath.set(created.path, created);
    itemInput.value = "";
    quantityInput.value = "";
    aisleSelect.value = "";
    notesInput.value = "";
    itemInput.focus();
    render();
  } catch (err) {
    errorEl.textContent = err.message || "Could not add item.";
  }
});

async function load() {
  const [records, stores, state] = await Promise.all([
    hs.records.listAll("grocery_items", { order_by: "create_time" }),
    hs.records.listAll("stores", { order_by: "create_time" }),
    hs.state.get().catch(() => ({})),
  ]);

  defaultStorePath = typeof state.default_store === "string" ? state.default_store : "";

  storesByPath.clear();
  for (const st of stores) {
    storesByPath.set(st.path, st);
  }

  itemsByPath.clear();
  for (const rec of records) {
    itemsByPath.set(rec.path, rec);
  }

  // Seed initial unchecked counts so initial load doesn't trigger confetti
  for (const group of buildStoreGroups()) {
    const key = group.store ? group.store.path : "__none__";
    prevStoreUnchecked.set(key, group.items.filter((r) => !r.checked).length);
  }

  render();
}

await load();

const stopWatchingItems = hs.records.watch(
  "grocery_items",
  (change) => {
    liveStatusEl.textContent = "Live sync on";
    const prev = itemsByPath.get(change.path);
    const isRemote = !wasTouchedLocally(change.path);

    if (change.op === "remove") {
      itemsByPath.delete(change.path);
      if (isRemote && prev && prev.item) {
        queueRemoteChangeToast(`Removed ${prev.item}`);
      }
    } else if (change.record) {
      itemsByPath.set(change.path, change.record);
      if (isRemote && change.record.item) {
        if (!prev) {
          queueRemoteChangeToast(`Added ${change.record.item}`);
        } else if (Boolean(prev.checked) !== Boolean(change.record.checked)) {
          queueRemoteChangeToast(
            change.record.checked
              ? `Checked off ${change.record.item}`
              : `Unchecked ${change.record.item}`,
          );
        }
      }
    }
    render();
  },
  {
    onError: () => {
      liveStatusEl.textContent = "Reconnecting…";
    },
  },
);

const stopWatchingStores = hs.records.watch(
  "stores",
  (change) => {
    if (change.op === "remove") {
      storesByPath.delete(change.path);
    } else if (change.record) {
      storesByPath.set(change.path, change.record);
    }
    render();
  },
  {
    onError: () => {
      liveStatusEl.textContent = "Reconnecting…";
    },
  },
);

window.addEventListener("pagehide", () => {
  stopWatchingItems();
  stopWatchingStores();
});

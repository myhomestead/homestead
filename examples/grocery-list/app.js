// A shared grocery list with its own `grocery_items` collection.
// Uses listAll() for initial load and watch() so two family members shopping
// at the same time see items added and checked off live.
import { connect } from "/_homestead/sdk.js";

const hs = await connect();

const listEl = document.getElementById("list");
const emptyEl = document.getElementById("empty");
const checkedSection = document.getElementById("checked-section");
const checkedHeading = document.getElementById("checked-heading");
const checkedListEl = document.getElementById("checked-list");
const liveStatusEl = document.getElementById("live-status");
const errorEl = document.getElementById("error");
const itemInput = document.getElementById("item");
const quantityInput = document.getElementById("quantity");
const aisleInput = document.getElementById("aisle");

const itemsByPath = new Map();

function sortItems(records) {
  return records.sort((a, b) => {
    const aisleA = (a.aisle || "").toLowerCase();
    const aisleB = (b.aisle || "").toLowerCase();
    if (aisleA !== aisleB) {
      if (!aisleA) return 1;
      if (!aisleB) return -1;
      return aisleA.localeCompare(aisleB);
    }
    return String(a.create_time || "").localeCompare(String(b.create_time || ""));
  });
}

function renderRow(record) {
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
    aisle.textContent = record.aisle;
    meta.append(aisle);
  }

  const label = document.createElement("label");
  label.className = "item-label";
  label.append(box, title);
  if (meta.childElementCount > 0) {
    label.append(meta);
  }

  const removeBtn = document.createElement("button");
  removeBtn.type = "button";
  removeBtn.className = "hs-btn remove-btn";
  removeBtn.setAttribute("aria-label", `Remove ${record.item}`);
  removeBtn.textContent = "Remove";
  removeBtn.addEventListener("click", async () => {
    removeBtn.disabled = true;
    errorEl.textContent = "";
    try {
      await hs.records.delete(record.path);
      itemsByPath.delete(record.path);
      render();
    } catch (err) {
      errorEl.textContent = err.message || "Could not remove item.";
      removeBtn.disabled = false;
    }
  });

  const li = document.createElement("li");
  li.append(label, removeBtn);
  return li;
}

function render() {
  const all = [...itemsByPath.values()];
  const active = sortItems(all.filter((r) => !r.checked));
  const checked = sortItems(all.filter((r) => r.checked));

  listEl.replaceChildren(...active.map(renderRow));
  listEl.hidden = active.length === 0;
  emptyEl.hidden = active.length > 0;

  checkedHeading.textContent = `In the cart (${checked.length})`;
  checkedListEl.replaceChildren(...checked.map(renderRow));
  checkedSection.hidden = checked.length === 0;
}

async function load() {
  const records = await hs.records.listAll("grocery_items", {
    order_by: "create_time",
  });
  itemsByPath.clear();
  for (const rec of records) {
    itemsByPath.set(rec.path, rec);
  }
  render();
}

document.getElementById("add").addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const item = itemInput.value.trim();
  if (!item) return;
  errorEl.textContent = "";
  const body = { item, checked: false };
  const quantity = quantityInput.value.trim();
  const aisle = aisleInput.value.trim();
  if (quantity) body.quantity = quantity;
  if (aisle) body.aisle = aisle;
  try {
    const created = await hs.records.create("grocery_items", body);
    itemsByPath.set(created.path, created);
    itemInput.value = "";
    quantityInput.value = "";
    aisleInput.value = "";
    itemInput.focus();
    render();
  } catch (err) {
    errorEl.textContent = err.message || "Could not add item.";
  }
});

document.getElementById("clear-checked").addEventListener("click", async () => {
  const checked = [...itemsByPath.values()].filter((r) => r.checked);
  if (checked.length === 0) return;
  errorEl.textContent = "";
  for (const rec of checked) {
    try {
      await hs.records.delete(rec.path);
      itemsByPath.delete(rec.path);
    } catch (err) {
      errorEl.textContent = err.message || "Could not clear some items.";
    }
  }
  render();
});

await load();

const stopWatching = hs.records.watch(
  "grocery_items",
  (change) => {
    liveStatusEl.textContent = "Live sync on";
    if (change.op === "remove") {
      itemsByPath.delete(change.path);
    } else if (change.record) {
      itemsByPath.set(change.path, change.record);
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
  stopWatching();
});

// Household Documents app: upload PDFs and photos, organize into collections,
// tag, link to people, classify with AI, and view cross-app links (such as
// receipts automatically synced into the Receipts app when installed).
import { connect } from "/_homestead/sdk.js";

const hs = await connect();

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
];

const DOC_TYPE_LABEL = new Map(DOC_TYPES.map((t) => [t.id, t.label]));
const MAX_FILE_BYTES = 20 * 1024 * 1024;

// DOM refs
const docCountEl = document.getElementById("doc-count");
const toggleCollectionsBtn = document.getElementById("toggle-collections-btn");
const closeCollectionsBtn = document.getElementById("close-collections-btn");
const collectionsPanel = document.getElementById("collections-panel");
const addCollectionForm = document.getElementById("add-collection-form");
const newCollectionName = document.getElementById("new-collection-name");
const collectionsListEl = document.getElementById("collections-list");
const collectionsEmptyEl = document.getElementById("collections-empty");

const searchInput = document.getElementById("search-input");
const typeFilter = document.getElementById("type-filter");
const collectionFilter = document.getElementById("collection-filter");
const personFilter = document.getElementById("person-filter");
const errorEl = document.getElementById("error");
const docListEl = document.getElementById("doc-list");
const emptyEl = document.getElementById("empty");

const openUploadBtn = document.getElementById("open-upload-btn");
const uploadDialog = document.getElementById("upload-dialog");
const uploadForm = document.getElementById("upload-form");
const uploadCloseBtn = document.getElementById("upload-close");
const uploadCancelBtn = document.getElementById("upload-cancel");
const uploadFileInput = document.getElementById("upload-file");
const uploadTitleInput = document.getElementById("upload-title");
const uploadTypeSelect = document.getElementById("upload-type");
const uploadCollectionSelect = document.getElementById("upload-collection");
const uploadTagsInput = document.getElementById("upload-tags");
const uploadStatusEl = document.getElementById("upload-status");
const uploadSubmitBtn = document.getElementById("upload-submit");

const detailDialog = document.getElementById("detail-dialog");
const detailForm = document.getElementById("detail-form");
const detailHeading = document.getElementById("detail-heading");
const detailCloseBtn = document.getElementById("detail-close");
const detailCancelBtn = document.getElementById("detail-cancel-btn");
const detailLinkedBanner = document.getElementById("detail-linked-banner");
const detailPreviewWrap = document.getElementById("detail-preview-wrap");
const detailPreviewImg = document.getElementById("detail-preview-img");
const detailDownloadBtn = document.getElementById("detail-download-btn");
const detailClassifyBtn = document.getElementById("detail-classify-btn");
const detailStatusPill = document.getElementById("detail-status-pill");
const detailTitle = document.getElementById("detail-title");
const detailType = document.getElementById("detail-type");
const detailMerchant = document.getElementById("detail-merchant");
const detailDate = document.getElementById("detail-date");
const detailAmount = document.getElementById("detail-amount");
const detailTaxYear = document.getElementById("detail-tax-year");
const detailCategory = document.getElementById("detail-category");
const detailPerson = document.getElementById("detail-person");
const detailTags = document.getElementById("detail-tags");
const detailNotes = document.getElementById("detail-notes");
const detailStatusEl = document.getElementById("detail-status");
const detailDeleteBtn = document.getElementById("detail-delete-btn");

const toastRegion = document.getElementById("toast-region");

// Populate doc type dropdowns
for (const t of DOC_TYPES) {
  const fOpt = document.createElement("option");
  fOpt.value = t.id;
  fOpt.textContent = t.label;
  typeFilter.append(fOpt);

  if (t.id !== "unknown") {
    const uOpt = document.createElement("option");
    uOpt.value = t.id;
    uOpt.textContent = t.label;
    uploadTypeSelect.append(uOpt);
  }

  const dOpt = document.createElement("option");
  dOpt.value = t.id;
  dOpt.textContent = t.label;
  detailType.append(dOpt);
}

const docsByPath = new Map();
const collectionsByPath = new Map();
const peopleByPath = new Map();

let activeDetailPath = null;
let previewObjectUrl = null;

function showToast(msg) {
  const el = document.createElement("div");
  el.className = "toast";
  el.textContent = msg;
  toastRegion.append(el);
  window.setTimeout(() => el.remove(), 3500);
}

function parseTags(text) {
  return String(text || "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
}

function formatMoney(val) {
  if (typeof val !== "number" || !Number.isFinite(val)) return "";
  return `$${val.toFixed(2)}`;
}

function formatShortDate(iso) {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toISOString().slice(0, 10);
}

function linkedReceiptLabel(doc) {
  const ext = doc && doc.ext && doc.ext.receipts;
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

function personDisplayName(path) {
  const p = peopleByPath.get(path);
  return (p && (p.display_name || p.name)) || path;
}

function syncSelects() {
  const cols = [...collectionsByPath.values()].sort((a, b) =>
    String(a.name || "").localeCompare(String(b.name || "")),
  );
  const prevColFilter = collectionFilter.value;
  const colOpts = [new Option("All collections", "")];
  const uploadColOpts = [new Option("None", "")];
  for (const c of cols) {
    colOpts.push(new Option(c.name, c.path));
    uploadColOpts.push(new Option(c.name, c.path));
  }
  collectionFilter.replaceChildren(...colOpts);
  collectionFilter.value = collectionsByPath.has(prevColFilter) ? prevColFilter : "";
  uploadCollectionSelect.replaceChildren(...uploadColOpts);

  const people = [...peopleByPath.values()].sort((a, b) =>
    String(a.display_name || a.name || "").localeCompare(String(b.display_name || b.name || "")),
  );
  const prevPersonFilter = personFilter.value;
  const pFilterOpts = [new Option("Everyone", "")];
  const pDetailOpts = [new Option("None", "")];
  for (const p of people) {
    const label = p.display_name || p.name || p.path;
    pFilterOpts.push(new Option(label, p.path));
    pDetailOpts.push(new Option(label, p.path));
  }
  personFilter.replaceChildren(...pFilterOpts);
  personFilter.value = peopleByPath.has(prevPersonFilter) ? prevPersonFilter : "";
  detailPerson.replaceChildren(...pDetailOpts);
}

function renderCollectionsPanel() {
  const cols = [...collectionsByPath.values()].sort((a, b) =>
    String(a.name || "").localeCompare(String(b.name || "")),
  );
  collectionsListEl.hidden = cols.length === 0;
  collectionsEmptyEl.hidden = cols.length > 0;

  const rows = cols.map((col) => {
    const li = document.createElement("li");
    const name = document.createElement("span");
    name.textContent = col.name;

    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "hs-btn hs-btn-danger small-btn";
    delBtn.textContent = "Delete";
    delBtn.addEventListener("click", async () => {
      delBtn.disabled = true;
      try {
        await hs.records.delete(col.path);
        collectionsByPath.delete(col.path);
        render();
        showToast(`Deleted collection ${col.name}`);
      } catch (err) {
        errorEl.textContent = err.message || "Could not delete collection.";
        delBtn.disabled = false;
      }
    });

    li.append(name, delBtn);
    return li;
  });
  collectionsListEl.replaceChildren(...rows);
}

function filteredDocs() {
  const q = searchInput.value.trim().toLowerCase();
  const typeVal = typeFilter.value;
  const colVal = collectionFilter.value;
  const personVal = personFilter.value;

  return [...docsByPath.values()]
    .filter((doc) => {
      if (typeVal && (doc.doc_type || "unknown") !== typeVal) return false;
      if (colVal && !(Array.isArray(doc.collections) && doc.collections.includes(colVal))) {
        return false;
      }
      if (personVal && !(Array.isArray(doc.people) && doc.people.includes(personVal))) {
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
}

function renderDocRow(doc) {
  const li = document.createElement("li");
  li.className = "doc-row";
  li.tabIndex = 0;

  const main = document.createElement("div");
  main.className = "doc-main";

  const titleLine = document.createElement("div");
  titleLine.className = "doc-title-line";

  const title = document.createElement("span");
  title.className = "doc-title";
  title.textContent = doc.title || doc.file_name || "Untitled document";
  titleLine.append(title);

  const typePill = document.createElement("span");
  typePill.className = doc.parse_status === "pending" ? "hs-pill pill-pending" : "hs-pill";
  typePill.textContent = DOC_TYPE_LABEL.get(doc.doc_type || "unknown") || doc.doc_type || "Unclassified";
  titleLine.append(typePill);

  const linkedLabel = linkedReceiptLabel(doc);
  if (linkedLabel) {
    const linkedPill = document.createElement("span");
    linkedPill.className = "hs-pill pill-linked";
    linkedPill.textContent = linkedLabel;
    titleLine.append(linkedPill);
  }

  main.append(titleLine);

  const meta = document.createElement("div");
  meta.className = "doc-meta";
  if (doc.merchant_or_org) {
    const s = document.createElement("span");
    s.textContent = doc.merchant_or_org;
    meta.append(s);
  }
  const dateStr = formatShortDate(doc.document_date || doc.create_time);
  if (dateStr) {
    const s = document.createElement("span");
    s.textContent = dateStr;
    meta.append(s);
  }
  if (typeof doc.amount === "number" && Number.isFinite(doc.amount)) {
    const s = document.createElement("span");
    s.textContent = formatMoney(doc.amount);
    meta.append(s);
  }
  if (Array.isArray(doc.people) && doc.people.length > 0) {
    const s = document.createElement("span");
    s.textContent = doc.people.map(personDisplayName).join(", ");
    meta.append(s);
  }
  if (Array.isArray(doc.tags) && doc.tags.length > 0) {
    const s = document.createElement("span");
    s.textContent = doc.tags.map((t) => `#${t}`).join(" ");
    meta.append(s);
  }
  if (meta.childElementCount > 0) {
    main.append(meta);
  }

  li.append(main);
  li.addEventListener("click", () => openDetail(doc.path));
  li.addEventListener("keydown", (ev) => {
    if (ev.key === "Enter" || ev.key === " ") {
      ev.preventDefault();
      openDetail(doc.path);
    }
  });
  return li;
}

function render() {
  syncSelects();
  renderCollectionsPanel();

  const docs = filteredDocs();
  docCountEl.textContent = String(docs.length);
  docListEl.replaceChildren(...docs.map(renderDocRow));
  docListEl.hidden = docs.length === 0;
  emptyEl.hidden = docs.length > 0;
  emptyEl.textContent = docsByPath.size === 0
    ? "No documents yet. Upload a PDF or photo to get started."
    : "No documents match the current filters.";
}

function clearDetailPreview() {
  if (previewObjectUrl) {
    URL.revokeObjectURL(previewObjectUrl);
    previewObjectUrl = null;
  }
  detailPreviewWrap.hidden = true;
  detailPreviewImg.hidden = true;
  detailPreviewImg.removeAttribute("src");
}

async function openDetail(path) {
  const doc = docsByPath.get(path);
  if (!doc) return;
  activeDetailPath = path;
  syncSelects();
  clearDetailPreview();

  detailHeading.textContent = doc.title || "Document";
  detailStatusPill.textContent = doc.parse_status || "pending";
  detailTitle.value = doc.title || "";
  detailType.value = doc.doc_type || "unknown";
  detailMerchant.value = doc.merchant_or_org || "";
  detailDate.value = formatShortDate(doc.document_date);
  detailAmount.value = typeof doc.amount === "number" ? String(doc.amount) : "";
  detailTaxYear.value = typeof doc.tax_year === "number" ? String(doc.tax_year) : "";
  detailCategory.value = doc.category || "";
  detailPerson.value = Array.isArray(doc.people) && doc.people[0] ? doc.people[0] : "";
  detailTags.value = Array.isArray(doc.tags) ? doc.tags.join(", ") : "";
  detailNotes.value = doc.notes || doc.summary || "";
  detailStatusEl.textContent = "";

  const linkedLabel = linkedReceiptLabel(doc);
  if (linkedLabel) {
    detailLinkedBanner.textContent = linkedLabel;
    detailLinkedBanner.hidden = false;
  } else {
    detailLinkedBanner.hidden = true;
  }

  if (typeof detailDialog.showModal === "function") {
    detailDialog.showModal();
  }

  if (doc.file && typeof doc.mime_type === "string" && doc.mime_type.startsWith("image/")) {
    try {
      const blob = await hs.blobs.download(doc.file);
      if (activeDetailPath !== path) return;
      previewObjectUrl = URL.createObjectURL(blob);
      detailPreviewImg.src = previewObjectUrl;
      detailPreviewImg.hidden = false;
      detailPreviewWrap.hidden = false;
    } catch {
      // Ignore preview download errors; Download button remains available.
    }
  }
}

function closeDetail() {
  activeDetailPath = null;
  clearDetailPreview();
  detailDialog.close();
}

// Event handlers
toggleCollectionsBtn.addEventListener("click", () => {
  collectionsPanel.hidden = !collectionsPanel.hidden;
  if (!collectionsPanel.hidden) newCollectionName.focus();
});

closeCollectionsBtn.addEventListener("click", () => {
  collectionsPanel.hidden = true;
});

addCollectionForm.addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const name = newCollectionName.value.trim();
  if (!name) return;
  errorEl.textContent = "";
  try {
    const created = await hs.records.create("document_collections", { name });
    collectionsByPath.set(created.path, created);
    newCollectionName.value = "";
    render();
    showToast(`Added collection ${name}`);
  } catch (err) {
    errorEl.textContent = err.message || "Could not create collection.";
  }
});

for (const el of [searchInput, typeFilter, collectionFilter, personFilter]) {
  el.addEventListener("input", render);
  el.addEventListener("change", render);
}

openUploadBtn.addEventListener("click", () => {
  uploadForm.reset();
  uploadStatusEl.textContent = "";
  uploadSubmitBtn.disabled = false;
  syncSelects();
  if (typeof uploadDialog.showModal === "function") {
    uploadDialog.showModal();
  }
});

uploadCloseBtn.addEventListener("click", () => uploadDialog.close());
uploadCancelBtn.addEventListener("click", () => uploadDialog.close());

uploadForm.addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const file = uploadFileInput.files && uploadFileInput.files[0];
  if (!file) return;
  if (file.size > MAX_FILE_BYTES) {
    uploadStatusEl.textContent = "File is too large (maximum 20 MB).";
    return;
  }

  uploadSubmitBtn.disabled = true;
  uploadStatusEl.textContent = "Uploading file…";
  try {
    const blob = await hs.blobs.upload(file);
    const manualTitle = uploadTitleInput.value.trim();
    const chosenType = uploadTypeSelect.value || "unknown";
    const body = {
      title: manualTitle || file.name,
      title_edited: Boolean(manualTitle),
      file: blob.path,
      mime_type: file.type || "application/octet-stream",
      file_name: file.name,
      doc_type: chosenType,
      parse_status: chosenType === "unknown" ? "pending" : "parsed",
    };
    const col = uploadCollectionSelect.value;
    if (col) body.collections = [col];
    const tags = parseTags(uploadTagsInput.value);
    if (tags.length > 0) body.tags = tags;

    const created = await hs.records.create("documents", body);
    docsByPath.set(created.path, created);
    render();
    uploadDialog.close();
    showToast(`Uploaded ${created.title}`);
  } catch (err) {
    uploadStatusEl.textContent = err.message || "Could not upload document.";
    uploadSubmitBtn.disabled = false;
  }
});

detailCloseBtn.addEventListener("click", closeDetail);
detailCancelBtn.addEventListener("click", closeDetail);

detailDownloadBtn.addEventListener("click", async () => {
  const doc = docsByPath.get(activeDetailPath);
  if (!doc || !doc.file) return;
  try {
    const blob = await hs.blobs.download(doc.file);
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = doc.file_name || `${doc.title || "document"}`;
    document.body.append(a);
    a.click();
    a.remove();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  } catch (err) {
    detailStatusEl.textContent = err.message || "Could not download file.";
  }
});

detailClassifyBtn.addEventListener("click", async () => {
  const doc = docsByPath.get(activeDetailPath);
  if (!doc) return;
  detailClassifyBtn.disabled = true;
  detailStatusEl.textContent = "Classifying with AI…";
  try {
    const forced = detailType.value && detailType.value !== "unknown" ? detailType.value : undefined;
    const res = await hs.handlers.run("classify", { path: doc.path, doc_type: forced });
    if (res && res.result && res.result.skipped === "ai_unavailable") {
      detailStatusEl.textContent = "Vision AI is not enabled in Homestead Settings.";
    } else {
      const fresh = await hs.records.get(doc.path);
      docsByPath.set(fresh.path, fresh);
      render();
      openDetail(fresh.path);
      showToast("Document classified");
    }
  } catch (err) {
    detailStatusEl.textContent = err.message || "Could not classify document.";
  } finally {
    detailClassifyBtn.disabled = false;
  }
});

detailForm.addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const doc = docsByPath.get(activeDetailPath);
  if (!doc) return;
  detailStatusEl.textContent = "Saving…";
  try {
    const nextTitle = detailTitle.value.trim() || doc.title;
    const patch = {
      title: nextTitle,
      title_edited: Boolean(doc.title_edited || nextTitle !== doc.title),
      doc_type: detailType.value || "unknown",
      merchant_or_org: detailMerchant.value.trim() || null,
      document_date: detailDate.value ? `${detailDate.value}T12:00:00Z` : null,
      amount: detailAmount.value ? Number(detailAmount.value) : null,
      tax_year: detailTaxYear.value ? Number(detailTaxYear.value) : null,
      category: detailCategory.value.trim() || null,
      people: detailPerson.value ? [detailPerson.value] : [],
      tags: parseTags(detailTags.value),
      notes: detailNotes.value.trim() || null,
    };
    if (patch.doc_type !== "unknown" && doc.parse_status === "pending") {
      patch.parse_status = "parsed";
    }
    const updated = await hs.records.update(doc.path, patch);
    docsByPath.set(updated.path, updated);
    render();
    closeDetail();
    showToast("Saved document");
  } catch (err) {
    detailStatusEl.textContent = err.message || "Could not save changes.";
  }
});

detailDeleteBtn.addEventListener("click", async () => {
  const doc = docsByPath.get(activeDetailPath);
  if (!doc) return;
  detailDeleteBtn.disabled = true;
  try {
    await hs.records.delete(doc.path);
    docsByPath.delete(doc.path);
    render();
    closeDetail();
    showToast(`Deleted ${doc.title}`);
  } catch (err) {
    detailStatusEl.textContent = err.message || "Could not delete document.";
  } finally {
    detailDeleteBtn.disabled = false;
  }
});

async function load() {
  const [docs, cols, people] = await Promise.all([
    hs.records.listAll("documents", { order_by: "-create_time" }),
    hs.records.listAll("document_collections", { order_by: "create_time" }),
    hs.records.listAll("people"),
  ]);
  docsByPath.clear();
  for (const d of docs) docsByPath.set(d.path, d);
  collectionsByPath.clear();
  for (const c of cols) collectionsByPath.set(c.path, c);
  peopleByPath.clear();
  for (const p of people) peopleByPath.set(p.path, p);
  render();
}

await load();

const stopWatchingDocs = hs.records.watch("documents", (change) => {
  if (change.op === "remove") {
    docsByPath.delete(change.path);
    if (activeDetailPath === change.path) closeDetail();
  } else if (change.record) {
    docsByPath.set(change.path, change.record);
    if (activeDetailPath === change.path) {
      const linked = linkedReceiptLabel(change.record);
      if (linked) {
        detailLinkedBanner.textContent = linked;
        detailLinkedBanner.hidden = false;
      }
    }
  }
  render();
});

const stopWatchingCols = hs.records.watch("document_collections", (change) => {
  if (change.op === "remove") {
    collectionsByPath.delete(change.path);
  } else if (change.record) {
    collectionsByPath.set(change.path, change.record);
  }
  render();
});

window.addEventListener("pagehide", () => {
  stopWatchingDocs();
  stopWatchingCols();
});

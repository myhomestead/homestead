// Receipts app: HSA Medical reimbursement vault + Charitable donation tracker.
// Works completely standalone, and automatically syncs medical & charitable
// receipts from the Documents app whenever both apps are installed.
import { connect } from "/_homestead/sdk.js";

const hs = await connect();

const MAX_FILE_BYTES = 10 * 1024 * 1024;
const HSA_CATEGORIES = ["Medical", "Dental", "Vision", "Rx"];

// DOM refs
const syncDocsBtn = document.getElementById("sync-docs-btn");
const addReceiptBtn = document.getElementById("add-receipt-btn");
const tabMedicalBtn = document.getElementById("tab-medical");
const tabCharitableBtn = document.getElementById("tab-charitable");
const panelMedical = document.getElementById("panel-medical");
const panelCharitable = document.getElementById("panel-charitable");
const errorEl = document.getElementById("error");

// Medical / HSA refs
const hsaStoredTotalEl = document.getElementById("hsa-stored-total");
const hsaReimbursedTotalEl = document.getElementById("hsa-reimbursed-total");
const hsaCountEl = document.getElementById("hsa-count");
const hsaBreakdownCard = document.getElementById("hsa-breakdown-card");
const hsaBreakdownEl = document.getElementById("hsa-breakdown");
const hsaFilteredTotalEl = document.getElementById("hsa-filtered-total");
const hsaStatusFilter = document.getElementById("hsa-status-filter");
const hsaCategoryFilter = document.getElementById("hsa-category-filter");
const hsaPersonFilter = document.getElementById("hsa-person-filter");
const hsaListEl = document.getElementById("hsa-list");
const hsaEmptyEl = document.getElementById("hsa-empty");

// Charitable refs
const charYearSelect = document.getElementById("char-year-select");
const charStatusFilter = document.getElementById("char-status-filter");
const charDeductibleTotalEl = document.getElementById("char-deductible-total");
const charDafTotalEl = document.getElementById("char-daf-total");
const charAttentionCountEl = document.getElementById("char-attention-count");
const charOrgCard = document.getElementById("char-org-card");
const charOrgBreakdownEl = document.getElementById("char-org-breakdown");
const charYearsCard = document.getElementById("char-years-card");
const charYearsBodyEl = document.getElementById("char-years-body");
const charListEl = document.getElementById("char-list");
const charEmptyEl = document.getElementById("char-empty");

// HSA dialog refs
const hsaDialog = document.getElementById("hsa-dialog");
const hsaDialogTitle = document.getElementById("hsa-dialog-title");
const hsaForm = document.getElementById("hsa-form");
const hsaCloseBtn = document.getElementById("hsa-close");
const hsaCancelBtn = document.getElementById("hsa-cancel");
const hsaFileInput = document.getElementById("hsa-file");
const hsaAiExtractBtn = document.getElementById("hsa-ai-extract-btn");
const hsaFormStatus = document.getElementById("hsa-form-status");
const hsaMerchantInput = document.getElementById("hsa-merchant");
const hsaAmountInput = document.getElementById("hsa-amount");
const hsaDateInput = document.getElementById("hsa-date");
const hsaCategorySelect = document.getElementById("hsa-category");
const hsaStatusSelect = document.getElementById("hsa-status");
const hsaPersonSelect = document.getElementById("hsa-person");
const hsaPatientInput = document.getElementById("hsa-patient");
const hsaNotesInput = document.getElementById("hsa-notes");

// Charitable dialog refs
const charDialog = document.getElementById("char-dialog");
const charDialogTitle = document.getElementById("char-dialog-title");
const charForm = document.getElementById("char-form");
const charCloseBtn = document.getElementById("char-close");
const charCancelBtn = document.getElementById("char-cancel");
const charFileInput = document.getElementById("char-file");
const charAiExtractBtn = document.getElementById("char-ai-extract-btn");
const charFormStatus = document.getElementById("char-form-status");
const charOrgInput = document.getElementById("char-org");
const charEinInput = document.getElementById("char-ein");
const charDateInput = document.getElementById("char-date");
const charTaxYearInput = document.getElementById("char-tax-year");
const charGiftTypeSelect = document.getElementById("char-gift-type");
const charAmountInput = document.getElementById("char-amount");
const charValueReceivedInput = document.getElementById("char-value-received");
const charSourceSelect = document.getElementById("char-source");
const charPersonSelect = document.getElementById("char-person");
const charStatusSelect = document.getElementById("char-status");
const charPropertyInput = document.getElementById("char-property");
const charGorsInput = document.getElementById("char-gors");
const charNotesInput = document.getElementById("char-notes");

const toastRegion = document.getElementById("toast-region");

// State
const hsaByPath = new Map();
const charByPath = new Map();
const peopleByPath = new Map();

let activeTab = "medical";
let selectedCharYear = null;
let editingHsaPath = null;
let editingCharPath = null;
let pendingHsaBlob = null;
let pendingCharBlob = null;

function showToast(msg) {
  const el = document.createElement("div");
  el.className = "toast";
  el.textContent = msg;
  toastRegion.append(el);
  window.setTimeout(() => el.remove(), 3500);
}

function fmtMoney(n) {
  const val = typeof n === "number" && Number.isFinite(n) ? n : 0;
  return `$${val.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

function fmtDate(iso) {
  if (!iso) return "";
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? "" : d.toISOString().slice(0, 10);
}

function todayDateStr() {
  return new Date().toISOString().slice(0, 10);
}

function personName(path) {
  const p = peopleByPath.get(path);
  return (p && (p.display_name || p.name)) || path || "";
}

function effectiveTaxYear(rec) {
  if (typeof rec.tax_year === "number" && Number.isInteger(rec.tax_year)) return rec.tax_year;
  const d = new Date(rec.donation_date || rec.create_time || Date.now());
  return Number.isNaN(d.getTime()) ? new Date().getFullYear() : d.getFullYear();
}

function deductibleAmount(rec) {
  if (rec.source === "DAF") return 0;
  if (typeof rec.amount !== "number" || !Number.isFinite(rec.amount)) return 0;
  const received = typeof rec.value_received === "number" && Number.isFinite(rec.value_received)
    ? rec.value_received
    : 0;
  return Math.max(0, rec.amount - received);
}

function needsValue(rec) {
  return typeof rec.amount !== "number" || !Number.isFinite(rec.amount) || rec.amount <= 0;
}

function missingSubstantiation(rec) {
  const amt = typeof rec.amount === "number" && Number.isFinite(rec.amount) ? rec.amount : 0;
  return amt >= 250 && !rec.receipt_file && !rec.source_document;
}

function setTab(tab) {
  activeTab = tab === "charitable" ? "charitable" : "medical";
  tabMedicalBtn.classList.toggle("is-active", activeTab === "medical");
  tabMedicalBtn.setAttribute("aria-selected", String(activeTab === "medical"));
  tabCharitableBtn.classList.toggle("is-active", activeTab === "charitable");
  tabCharitableBtn.setAttribute("aria-selected", String(activeTab === "charitable"));
  panelMedical.hidden = activeTab !== "medical";
  panelCharitable.hidden = activeTab !== "charitable";
  addReceiptBtn.textContent = activeTab === "charitable" ? "+ Add charitable gift" : "+ Add HSA receipt";
}

function syncPeopleSelects() {
  const people = [...peopleByPath.values()].sort((a, b) =>
    String(a.display_name || a.name || "").localeCompare(String(b.display_name || b.name || "")),
  );
  const prevFilter = hsaPersonFilter.value;
  hsaPersonFilter.replaceChildren(
    new Option("Everyone", ""),
    ...people.map((p) => new Option(p.display_name || p.name || p.path, p.path)),
  );
  hsaPersonFilter.value = peopleByPath.has(prevFilter) ? prevFilter : "";

  for (const sel of [hsaPersonSelect, charPersonSelect]) {
    const prev = sel.value;
    sel.replaceChildren(
      new Option("None", ""),
      ...people.map((p) => new Option(p.display_name || p.name || p.path, p.path)),
    );
    sel.value = peopleByPath.has(prev) ? prev : "";
  }
}

function renderBreakdown(container, entries) {
  const max = entries.reduce((m, e) => Math.max(m, e.total), 0);
  const rows = entries.map((e) => {
    const row = document.createElement("div");
    row.className = "breakdown-row";

    const top = document.createElement("div");
    top.className = "breakdown-top";
    const label = document.createElement("span");
    label.textContent = `${e.label} (${e.count})`;
    const val = document.createElement("strong");
    val.textContent = fmtMoney(e.total);
    top.append(label, val);

    const barBg = document.createElement("div");
    barBg.className = "breakdown-bar-bg";
    const fill = document.createElement("div");
    fill.className = "breakdown-bar-fill";
    fill.style.width = max > 0 ? `${Math.max(4, Math.round((e.total / max) * 100))}%` : "0%";
    barBg.append(fill);

    row.append(top, barBg);
    return row;
  });
  container.replaceChildren(...rows);
}

async function downloadBlob(blobPath, fallbackName) {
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
    errorEl.textContent = err.message || "Could not download file.";
  }
}

function renderMedical() {
  const all = [...hsaByPath.values()];
  const storedTotal = all
    .filter((r) => r.status !== "Reimbursed")
    .reduce((sum, r) => sum + (Number(r.amount) || 0), 0);
  const reimbursedTotal = all
    .filter((r) => r.status === "Reimbursed")
    .reduce((sum, r) => sum + (Number(r.amount) || 0), 0);

  hsaStoredTotalEl.textContent = fmtMoney(storedTotal);
  hsaReimbursedTotalEl.textContent = fmtMoney(reimbursedTotal);
  hsaCountEl.textContent = String(all.length);

  const byCat = HSA_CATEGORIES.map((cat) => {
    const matching = all.filter((r) => r.category === cat);
    return {
      label: cat,
      count: matching.length,
      total: matching.reduce((s, r) => s + (Number(r.amount) || 0), 0),
    };
  }).filter((e) => e.count > 0);
  hsaBreakdownCard.hidden = byCat.length === 0;
  if (byCat.length > 0) renderBreakdown(hsaBreakdownEl, byCat);

  const statusVal = hsaStatusFilter.value;
  const catVal = hsaCategoryFilter.value;
  const personVal = hsaPersonFilter.value;

  const filtered = all
    .filter((r) => {
      if (statusVal && r.status !== statusVal) return false;
      if (catVal && r.category !== catVal) return false;
      if (personVal && r.person !== personVal) return false;
      return true;
    })
    .sort((a, b) => String(b.service_date || "").localeCompare(String(a.service_date || "")));

  const filteredSum = filtered.reduce((s, r) => s + (Number(r.amount) || 0), 0);
  hsaFilteredTotalEl.textContent = `${fmtMoney(filteredSum)} (${filtered.length})`;

  const rows = filtered.map((rec) => {
    const li = document.createElement("li");
    li.className = "receipt-row";

    const main = document.createElement("div");
    main.className = "receipt-main";

    const titleLine = document.createElement("div");
    titleLine.className = "receipt-title-line";
    const title = document.createElement("span");
    title.className = "receipt-title";
    title.textContent = `${rec.merchant} — ${fmtMoney(rec.amount)}`;
    titleLine.append(title);

    const catPill = document.createElement("span");
    catPill.className = "hs-pill";
    catPill.textContent = rec.category || "Medical";
    titleLine.append(catPill);

    const statusPill = document.createElement("span");
    statusPill.className = rec.status === "Reimbursed" ? "hs-pill pill-muted" : "hs-pill";
    statusPill.textContent = rec.status || "Stored";
    titleLine.append(statusPill);

    if (rec.source_document) {
      const srcPill = document.createElement("span");
      srcPill.className = "hs-pill pill-source";
      srcPill.textContent = "From Documents";
      titleLine.append(srcPill);
    }

    main.append(titleLine);

    const meta = document.createElement("div");
    meta.className = "receipt-meta";
    const dateSpan = document.createElement("span");
    dateSpan.textContent = fmtDate(rec.service_date);
    meta.append(dateSpan);
    const who = rec.person ? personName(rec.person) : rec.patient;
    if (who) {
      const s = document.createElement("span");
      s.textContent = who;
      meta.append(s);
    }
    if (rec.notes) {
      const s = document.createElement("span");
      s.textContent = rec.notes;
      meta.append(s);
    }
    main.append(meta);

    const actions = document.createElement("div");
    actions.className = "receipt-actions";

    const toggleBtn = document.createElement("button");
    toggleBtn.type = "button";
    toggleBtn.className = "hs-btn small-btn";
    toggleBtn.textContent = rec.status === "Reimbursed" ? "Mark stored" : "Mark reimbursed";
    toggleBtn.addEventListener("click", async () => {
      const next = rec.status === "Reimbursed" ? "Stored" : "Reimbursed";
      const updated = await hs.records.update(rec.path, { status: next });
      hsaByPath.set(updated.path, updated);
      render();
    });
    actions.append(toggleBtn);

    if (rec.receipt_file) {
      const fileBtn = document.createElement("button");
      fileBtn.type = "button";
      fileBtn.className = "hs-btn small-btn";
      fileBtn.textContent = "File";
      fileBtn.addEventListener("click", () => downloadBlob(rec.receipt_file, `${rec.merchant}-receipt`));
      actions.append(fileBtn);
    }

    const editBtn = document.createElement("button");
    editBtn.type = "button";
    editBtn.className = "hs-btn small-btn";
    editBtn.textContent = "Edit";
    editBtn.addEventListener("click", () => openHsaDialog(rec));
    actions.append(editBtn);

    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "hs-btn hs-btn-danger small-btn";
    delBtn.textContent = "Delete";
    delBtn.addEventListener("click", async () => {
      await hs.records.delete(rec.path);
      hsaByPath.delete(rec.path);
      render();
      showToast(`Deleted ${rec.merchant}`);
    });
    actions.append(delBtn);

    li.append(main, actions);
    return li;
  });

  hsaListEl.replaceChildren(...rows);
  hsaListEl.hidden = filtered.length === 0;
  hsaEmptyEl.hidden = filtered.length > 0;
}

function renderCharitable() {
  const all = [...charByPath.values()];
  const currentYear = new Date().getFullYear();
  const yearsSet = new Set([currentYear]);
  for (const r of all) yearsSet.add(effectiveTaxYear(r));
  const years = [...yearsSet].sort((a, b) => b - a);

  if (selectedCharYear === null || !yearsSet.has(selectedCharYear)) {
    const hasCurrent = all.some((r) => effectiveTaxYear(r) === currentYear);
    selectedCharYear = hasCurrent ? currentYear : years[0];
  }

  charYearSelect.replaceChildren(...years.map((y) => new Option(String(y), String(y))));
  charYearSelect.value = String(selectedCharYear);

  const forYear = all.filter((r) => effectiveTaxYear(r) === selectedCharYear);
  const deductibleTotal = forYear.reduce((s, r) => s + deductibleAmount(r), 0);
  const dafTotal = forYear
    .filter((r) => r.source === "DAF")
    .reduce((s, r) => s + (Number(r.amount) || 0), 0);
  const attentionCount = forYear.filter((r) => needsValue(r) || missingSubstantiation(r)).length;

  charDeductibleTotalEl.textContent = fmtMoney(deductibleTotal);
  charDafTotalEl.textContent = fmtMoney(dafTotal);
  charAttentionCountEl.textContent = String(attentionCount);

  // Organization breakdown
  const orgMap = new Map();
  for (const r of forYear) {
    const key = r.organization || "Unknown";
    const prev = orgMap.get(key) || { label: key, count: 0, total: 0 };
    prev.count += 1;
    prev.total += deductibleAmount(r);
    orgMap.set(key, prev);
  }
  const orgEntries = [...orgMap.values()].sort((a, b) => b.total - a.total);
  charOrgCard.hidden = orgEntries.length === 0;
  if (orgEntries.length > 0) renderBreakdown(charOrgBreakdownEl, orgEntries);

  // By-year summary table
  const populatedYears = years.filter((y) => all.some((r) => effectiveTaxYear(r) === y));
  charYearsCard.hidden = populatedYears.length === 0;
  if (populatedYears.length > 0) {
    const trs = populatedYears.map((y) => {
      const yRecs = all.filter((r) => effectiveTaxYear(r) === y);
      const cash = yRecs
        .filter((r) => r.gift_type === "Cash")
        .reduce((s, r) => s + deductibleAmount(r), 0);
      const nonCash = yRecs
        .filter((r) => r.gift_type !== "Cash")
        .reduce((s, r) => s + deductibleAmount(r), 0);
      const tr = document.createElement("tr");
      if (y === selectedCharYear) tr.className = "is-selected";
      for (const cellText of [
        String(y),
        String(yRecs.length),
        fmtMoney(cash),
        fmtMoney(nonCash),
        fmtMoney(cash + nonCash),
      ]) {
        const td = document.createElement("td");
        td.textContent = cellText;
        tr.append(td);
      }
      tr.addEventListener("click", () => {
        selectedCharYear = y;
        renderCharitable();
      });
      return tr;
    });
    charYearsBodyEl.replaceChildren(...trs);
  }

  const statusVal = charStatusFilter.value;
  const filtered = forYear
    .filter((r) => !statusVal || r.status === statusVal)
    .sort((a, b) => String(b.donation_date || "").localeCompare(String(a.donation_date || "")));

  const rows = filtered.map((rec) => {
    const li = document.createElement("li");
    li.className = "receipt-row";

    const main = document.createElement("div");
    main.className = "receipt-main";

    const titleLine = document.createElement("div");
    titleLine.className = "receipt-title-line";
    const title = document.createElement("span");
    title.className = "receipt-title";
    const amtLabel = needsValue(rec) ? "Needs a value" : fmtMoney(rec.amount);
    title.textContent = `${rec.organization} — ${amtLabel}`;
    titleLine.append(title);

    const typePill = document.createElement("span");
    typePill.className = "hs-pill";
    typePill.textContent = rec.source === "DAF" ? `${rec.gift_type} · DAF` : rec.gift_type;
    titleLine.append(typePill);

    if (needsValue(rec)) {
      const warn = document.createElement("span");
      warn.className = "hs-pill pill-warn";
      warn.textContent = "Needs a value";
      titleLine.append(warn);
    }
    if (missingSubstantiation(rec)) {
      const warn = document.createElement("span");
      warn.className = "hs-pill pill-warn";
      warn.textContent = "Missing acknowledgment ($250+)";
      titleLine.append(warn);
    }
    if (rec.source_document) {
      const srcPill = document.createElement("span");
      srcPill.className = "hs-pill pill-source";
      srcPill.textContent = "From Documents";
      titleLine.append(srcPill);
    }

    main.append(titleLine);

    const meta = document.createElement("div");
    meta.className = "receipt-meta";
    const dateSpan = document.createElement("span");
    dateSpan.textContent = fmtDate(rec.donation_date);
    meta.append(dateSpan);
    if (rec.organization_ein) {
      const s = document.createElement("span");
      s.textContent = `EIN ${rec.organization_ein}`;
      meta.append(s);
    }
    if (rec.description_of_property) {
      const s = document.createElement("span");
      s.textContent = rec.description_of_property;
      meta.append(s);
    }
    if (typeof rec.value_received === "number" && rec.value_received > 0) {
      const s = document.createElement("span");
      s.textContent = `Deductible: ${fmtMoney(deductibleAmount(rec))} (less ${fmtMoney(rec.value_received)} received)`;
      meta.append(s);
    }
    main.append(meta);

    const actions = document.createElement("div");
    actions.className = "receipt-actions";

    const toggleBtn = document.createElement("button");
    toggleBtn.type = "button";
    toggleBtn.className = "hs-btn small-btn";
    toggleBtn.textContent = rec.status === "Claimed" ? "Mark unclaimed" : "Mark claimed";
    toggleBtn.addEventListener("click", async () => {
      const next = rec.status === "Claimed" ? "Unclaimed" : "Claimed";
      const updated = await hs.records.update(rec.path, { status: next });
      charByPath.set(updated.path, updated);
      render();
    });
    actions.append(toggleBtn);

    if (rec.receipt_file) {
      const fileBtn = document.createElement("button");
      fileBtn.type = "button";
      fileBtn.className = "hs-btn small-btn";
      fileBtn.textContent = "File";
      fileBtn.addEventListener("click", () => downloadBlob(rec.receipt_file, `${rec.organization}-receipt`));
      actions.append(fileBtn);
    }

    const editBtn = document.createElement("button");
    editBtn.type = "button";
    editBtn.className = "hs-btn small-btn";
    editBtn.textContent = "Edit";
    editBtn.addEventListener("click", () => openCharDialog(rec));
    actions.append(editBtn);

    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "hs-btn hs-btn-danger small-btn";
    delBtn.textContent = "Delete";
    delBtn.addEventListener("click", async () => {
      await hs.records.delete(rec.path);
      charByPath.delete(rec.path);
      render();
      showToast(`Deleted ${rec.organization}`);
    });
    actions.append(delBtn);

    li.append(main, actions);
    return li;
  });

  charListEl.replaceChildren(...rows);
  charListEl.hidden = filtered.length === 0;
  charEmptyEl.hidden = filtered.length > 0;
}

function render() {
  syncPeopleSelects();
  renderMedical();
  renderCharitable();
}

// HSA Dialog
function openHsaDialog(rec = null) {
  editingHsaPath = rec ? rec.path : null;
  pendingHsaBlob = rec && rec.receipt_file ? rec.receipt_file : null;
  hsaDialogTitle.textContent = rec ? "Edit HSA Receipt" : "Add HSA Receipt";
  hsaForm.reset();
  syncPeopleSelects();
  hsaFormStatus.textContent = "";
  hsaAiExtractBtn.disabled = true;

  if (rec) {
    hsaMerchantInput.value = rec.merchant || "";
    hsaAmountInput.value = typeof rec.amount === "number" ? String(rec.amount) : "";
    hsaDateInput.value = fmtDate(rec.service_date) || todayDateStr();
    hsaCategorySelect.value = rec.category || "Medical";
    hsaStatusSelect.value = rec.status || "Stored";
    hsaPersonSelect.value = rec.person || "";
    hsaPatientInput.value = rec.patient || "";
    hsaNotesInput.value = rec.notes || "";
  } else {
    hsaDateInput.value = todayDateStr();
    hsaCategorySelect.value = "Medical";
    hsaStatusSelect.value = "Stored";
  }

  if (typeof hsaDialog.showModal === "function") hsaDialog.showModal();
}

hsaFileInput.addEventListener("change", () => {
  const file = hsaFileInput.files && hsaFileInput.files[0];
  hsaAiExtractBtn.disabled = !file;
});

hsaAiExtractBtn.addEventListener("click", async () => {
  const file = hsaFileInput.files && hsaFileInput.files[0];
  if (!file) return;
  if (file.size > MAX_FILE_BYTES) {
    hsaFormStatus.textContent = "File is too large (max 10 MB).";
    return;
  }
  hsaAiExtractBtn.disabled = true;
  hsaFormStatus.textContent = "Reading receipt with AI…";
  try {
    const caps = await hs.ai.capabilities();
    if (!caps.available || (caps.tiers && caps.tiers.vision === false)) {
      hsaFormStatus.textContent = "Vision AI is not configured in Homestead Settings.";
      return;
    }
    const blob = await hs.blobs.upload(file);
    pendingHsaBlob = blob.path;
    const res = await hs.ai.extract({
      tier: "vision",
      blobs: [blob.path],
      system: "Extract merchant, service_date (YYYY-MM-DD), amount (number), category (Medical, Dental, Vision, or Rx), and patient from this medical receipt.",
      prompt: "Read this medical/HSA receipt.",
      schema: {
        type: "object",
        properties: {
          merchant: { type: "string" },
          service_date: { type: "string" },
          amount: { type: "number" },
          category: { type: "string", enum: HSA_CATEGORIES },
          patient: { type: "string" },
        },
      },
      max_tokens: 400,
    });
    const d = (res && res.data) || {};
    if (d.merchant) hsaMerchantInput.value = d.merchant;
    if (typeof d.amount === "number") hsaAmountInput.value = String(d.amount);
    if (d.service_date && /^\d{4}-\d{2}-\d{2}/.test(d.service_date)) {
      hsaDateInput.value = d.service_date.slice(0, 10);
    }
    if (d.category && HSA_CATEGORIES.includes(d.category)) hsaCategorySelect.value = d.category;
    if (d.patient) hsaPatientInput.value = d.patient;
    hsaFormStatus.textContent = "Fields pre-filled from photo.";
  } catch (err) {
    hsaFormStatus.textContent = err.message || "Could not read receipt photo.";
  } finally {
    hsaAiExtractBtn.disabled = false;
  }
});

hsaForm.addEventListener("submit", async (ev) => {
  ev.preventDefault();
  hsaFormStatus.textContent = "Saving…";
  try {
    let blobPath = pendingHsaBlob;
    const file = hsaFileInput.files && hsaFileInput.files[0];
    if (file && !blobPath) {
      if (file.size > MAX_FILE_BYTES) {
        hsaFormStatus.textContent = "File is too large (max 10 MB).";
        return;
      }
      const uploaded = await hs.blobs.upload(file);
      blobPath = uploaded.path;
    }

    const body = {
      merchant: hsaMerchantInput.value.trim(),
      amount: Number(hsaAmountInput.value),
      service_date: `${hsaDateInput.value}T12:00:00Z`,
      category: hsaCategorySelect.value,
      status: hsaStatusSelect.value,
    };
    if (hsaPersonSelect.value) body.person = hsaPersonSelect.value;
    if (hsaPatientInput.value.trim()) body.patient = hsaPatientInput.value.trim();
    if (hsaNotesInput.value.trim()) body.notes = hsaNotesInput.value.trim();
    if (blobPath) body.receipt_file = blobPath;

    const saved = editingHsaPath
      ? await hs.records.update(editingHsaPath, body)
      : await hs.records.create("hsa_receipts", body);
    hsaByPath.set(saved.path, saved);
    hsaDialog.close();
    render();
    showToast(editingHsaPath ? "Updated HSA receipt" : "Added HSA receipt");
  } catch (err) {
    hsaFormStatus.textContent = err.message || "Could not save receipt.";
  }
});

hsaCloseBtn.addEventListener("click", () => hsaDialog.close());
hsaCancelBtn.addEventListener("click", () => hsaDialog.close());

// Charitable Dialog
function openCharDialog(rec = null) {
  editingCharPath = rec ? rec.path : null;
  pendingCharBlob = rec && rec.receipt_file ? rec.receipt_file : null;
  charDialogTitle.textContent = rec ? "Edit Charitable Receipt" : "Add Charitable Receipt";
  charForm.reset();
  syncPeopleSelects();
  charFormStatus.textContent = "";
  charAiExtractBtn.disabled = true;

  if (rec) {
    charOrgInput.value = rec.organization || "";
    charEinInput.value = rec.organization_ein || "";
    charDateInput.value = fmtDate(rec.donation_date) || todayDateStr();
    charTaxYearInput.value = typeof rec.tax_year === "number" ? String(rec.tax_year) : "";
    charGiftTypeSelect.value = rec.gift_type || "Cash";
    charAmountInput.value = typeof rec.amount === "number" ? String(rec.amount) : "";
    charValueReceivedInput.value = typeof rec.value_received === "number" ? String(rec.value_received) : "";
    charSourceSelect.value = rec.source || "Self";
    charPersonSelect.value = rec.person || "";
    charStatusSelect.value = rec.status || "Unclaimed";
    charPropertyInput.value = rec.description_of_property || "";
    charGorsInput.value = rec.goods_or_services || "";
    charNotesInput.value = rec.notes || "";
  } else {
    charDateInput.value = todayDateStr();
    charGiftTypeSelect.value = "Cash";
    charSourceSelect.value = "Self";
    charStatusSelect.value = "Unclaimed";
  }

  if (typeof charDialog.showModal === "function") charDialog.showModal();
}

charFileInput.addEventListener("change", () => {
  const file = charFileInput.files && charFileInput.files[0];
  charAiExtractBtn.disabled = !file;
});

charAiExtractBtn.addEventListener("click", async () => {
  const file = charFileInput.files && charFileInput.files[0];
  if (!file) return;
  if (file.size > MAX_FILE_BYTES) {
    charFormStatus.textContent = "File is too large (max 10 MB).";
    return;
  }
  charAiExtractBtn.disabled = true;
  charFormStatus.textContent = "Reading acknowledgment with AI…";
  try {
    const caps = await hs.ai.capabilities();
    if (!caps.available || (caps.tiers && caps.tiers.vision === false)) {
      charFormStatus.textContent = "Vision AI is not configured in Homestead Settings.";
      return;
    }
    const blob = await hs.blobs.upload(file);
    pendingCharBlob = blob.path;
    const res = await hs.ai.extract({
      tier: "vision",
      blobs: [blob.path],
      system: "Extract charity organization, organization_ein, donation_date (YYYY-MM-DD), tax_year, amount (omit for unvalued goods), description_of_property, and goods_or_services verbatim from this charitable donation receipt.",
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
    const d = (res && res.data) || {};
    if (d.organization) charOrgInput.value = d.organization;
    if (d.organization_ein) charEinInput.value = d.organization_ein;
    if (d.donation_date && /^\d{4}-\d{2}-\d{2}/.test(d.donation_date)) {
      charDateInput.value = d.donation_date.slice(0, 10);
    }
    if (typeof d.tax_year === "number") charTaxYearInput.value = String(d.tax_year);
    if (typeof d.amount === "number" && d.amount > 0) {
      charAmountInput.value = String(d.amount);
      charGiftTypeSelect.value = "Cash";
    } else if (d.description_of_property) {
      charGiftTypeSelect.value = "Goods";
    }
    if (d.description_of_property) charPropertyInput.value = d.description_of_property;
    if (d.goods_or_services) charGorsInput.value = d.goods_or_services;
    charFormStatus.textContent = "Fields pre-filled from photo.";
  } catch (err) {
    charFormStatus.textContent = err.message || "Could not read acknowledgment photo.";
  } finally {
    charAiExtractBtn.disabled = false;
  }
});

charForm.addEventListener("submit", async (ev) => {
  ev.preventDefault();
  charFormStatus.textContent = "Saving…";
  try {
    let blobPath = pendingCharBlob;
    const file = charFileInput.files && charFileInput.files[0];
    if (file && !blobPath) {
      if (file.size > MAX_FILE_BYTES) {
        charFormStatus.textContent = "File is too large (max 10 MB).";
        return;
      }
      const uploaded = await hs.blobs.upload(file);
      blobPath = uploaded.path;
    }

    const body = {
      organization: charOrgInput.value.trim(),
      donation_date: `${charDateInput.value}T12:00:00Z`,
      gift_type: charGiftTypeSelect.value,
      source: charSourceSelect.value,
      status: charStatusSelect.value,
    };
    if (charEinInput.value.trim()) body.organization_ein = charEinInput.value.trim();
    if (charTaxYearInput.value) body.tax_year = Number(charTaxYearInput.value);
    if (charAmountInput.value) body.amount = Number(charAmountInput.value);
    if (charValueReceivedInput.value) body.value_received = Number(charValueReceivedInput.value);
    if (charPersonSelect.value) body.person = charPersonSelect.value;
    if (charPropertyInput.value.trim()) body.description_of_property = charPropertyInput.value.trim();
    if (charGorsInput.value.trim()) body.goods_or_services = charGorsInput.value.trim();
    if (charNotesInput.value.trim()) body.notes = charNotesInput.value.trim();
    if (blobPath) body.receipt_file = blobPath;

    const saved = editingCharPath
      ? await hs.records.update(editingCharPath, body)
      : await hs.records.create("charitable_receipts", body);
    charByPath.set(saved.path, saved);
    charDialog.close();
    render();
    showToast(editingCharPath ? "Updated charitable receipt" : "Added charitable receipt");
  } catch (err) {
    charFormStatus.textContent = err.message || "Could not save receipt.";
  }
});

charCloseBtn.addEventListener("click", () => charDialog.close());
charCancelBtn.addEventListener("click", () => charDialog.close());

// Top-level controls
tabMedicalBtn.addEventListener("click", () => setTab("medical"));
tabCharitableBtn.addEventListener("click", () => setTab("charitable"));
addReceiptBtn.addEventListener("click", () => {
  if (activeTab === "charitable") openCharDialog();
  else openHsaDialog();
});

for (const el of [hsaStatusFilter, hsaCategoryFilter, hsaPersonFilter]) {
  el.addEventListener("change", renderMedical);
}
charYearSelect.addEventListener("change", () => {
  selectedCharYear = Number(charYearSelect.value);
  renderCharitable();
});
charStatusFilter.addEventListener("change", renderCharitable);

syncDocsBtn.addEventListener("click", async () => {
  syncDocsBtn.disabled = true;
  syncDocsBtn.textContent = "Syncing…";
  try {
    const res = await hs.handlers.run("sync-documents", {});
    const imported = (res && res.result && res.result.imported) || 0;
    await loadReceipts();
    showToast(
      imported > 0
        ? `Imported ${imported} ${imported === 1 ? "receipt" : "receipts"} from Documents`
        : "Already up to date with Documents",
    );
  } catch (err) {
    errorEl.textContent = err.message || "Could not sync from Documents.";
  } finally {
    syncDocsBtn.disabled = false;
    syncDocsBtn.textContent = "Sync from Documents";
  }
});

async function detectDocumentsApp() {
  try {
    await hs.records.list("documents", { max_page_size: 1 });
    syncDocsBtn.hidden = false;
  } catch {
    syncDocsBtn.hidden = true;
  }
}

async function loadReceipts() {
  const [hsa, charitable, people] = await Promise.all([
    hs.records.listAll("hsa_receipts", { order_by: "-service_date" }),
    hs.records.listAll("charitable_receipts", { order_by: "-donation_date" }),
    hs.records.listAll("people"),
  ]);
  hsaByPath.clear();
  for (const r of hsa) hsaByPath.set(r.path, r);
  charByPath.clear();
  for (const r of charitable) charByPath.set(r.path, r);
  peopleByPath.clear();
  for (const p of people) peopleByPath.set(p.path, p);
  render();
}

const params = new URLSearchParams(window.location.search);
if (params.get("tab") === "charitable") setTab("charitable");
if (params.get("year")) {
  const parsed = Number(params.get("year"));
  if (Number.isInteger(parsed)) selectedCharYear = parsed;
}

await Promise.all([loadReceipts(), detectDocumentsApp()]);

const stopWatchingHsa = hs.records.watch("hsa_receipts", (change) => {
  if (change.op === "remove") hsaByPath.delete(change.path);
  else if (change.record) hsaByPath.set(change.path, change.record);
  render();
});

const stopWatchingChar = hs.records.watch("charitable_receipts", (change) => {
  if (change.op === "remove") charByPath.delete(change.path);
  else if (change.record) charByPath.set(change.path, change.record);
  render();
});

window.addEventListener("pagehide", () => {
  stopWatchingHsa();
  stopWatchingChar();
});

// Automatically mirrors classified medical and charitable donation documents
// into hsa_receipts or charitable_receipts when the Documents app is also
// installed. Uses documents:extend to stamp ext.receipts.linked_resource as an
// idempotency guard without modifying any of the document's own fields.

const HSA_CATEGORIES = ["Medical", "Dental", "Vision", "Rx"];

function asString(value) {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function asNumber(value) {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function toTimestamp(printed, fallback) {
  if (typeof printed === "string" && printed.trim()) {
    const raw = printed.trim();
    const iso = /^\d{4}-\d{2}-\d{2}$/.test(raw) ? `${raw}T12:00:00Z` : raw;
    const d = new Date(iso);
    if (!Number.isNaN(d.getTime())) return d.toISOString();
  }
  return fallback || new Date().toISOString();
}

function resolvePersonPath(doc) {
  if (Array.isArray(doc.people) && doc.people.length > 0 && typeof doc.people[0] === "string") {
    return doc.people[0];
  }
  const printed = asString(doc.person_name);
  if (!printed) return null;
  const target = printed.toLowerCase();
  const people = homestead.records.list("people", { max_page_size: 100 }).results || [];
  const matches = people.filter((p) => {
    const display = (p.display_name || p.name || "").trim().toLowerCase();
    return display && (display === target || display.includes(target) || target.includes(display));
  });
  return matches.length === 1 ? matches[0].path : null;
}

function mirrorDocument(doc) {
  if (!doc || !doc.path) return { skipped: "missing_document" };
  const existing = doc.ext && doc.ext.receipts && doc.ext.receipts.linked_resource;
  if (existing) {
    return { skipped: "already_linked", linked_resource: existing };
  }

  const docType = asString(doc.doc_type);
  const fallbackDate = doc.create_time || doc.update_time || new Date().toISOString();

  if (docType === "medical-receipt") {
    const rawCat = asString(doc.category);
    const category = rawCat && HSA_CATEGORIES.includes(rawCat) ? rawCat : "Medical";
    const body = {
      merchant: asString(doc.merchant_or_org) || asString(doc.title) || "Unknown provider",
      service_date: toTimestamp(doc.document_date, fallbackDate),
      amount: asNumber(doc.amount) !== null && doc.amount > 0 ? doc.amount : 0,
      category,
      status: "Stored",
      source_document: doc.path,
    };
    if (doc.file) body.receipt_file = doc.file;
    const patient = asString(doc.person_name);
    if (patient) body.patient = patient;
    const personPath = resolvePersonPath(doc);
    if (personPath) body.person = personPath;
    const notes = asString(doc.notes) || asString(doc.summary);
    if (notes) body.notes = notes;

    const created = homestead.records.create("hsa_receipts", body);
    homestead.records.update(doc.path, {
      ext: {
        receipts: {
          linked_resource: created.path,
          label: "Saved as an HSA receipt",
        },
      },
    });
    homestead.log(`Mirrored ${doc.path} -> ${created.path}`);
    return { created: created.path, kind: "hsa_receipt" };
  }

  if (docType === "charitable-donation-receipt") {
    const amount = asNumber(doc.amount);
    const property = asString(doc.description_of_property);
    const giftType = amount !== null && amount > 0 ? "Cash" : (property ? "Goods" : "Other");
    const source = asString(doc.donor_advised_fund) ? "DAF" : "Self";

    const body = {
      organization: asString(doc.merchant_or_org) || asString(doc.title) || "Unknown organization",
      donation_date: toTimestamp(doc.document_date, fallbackDate),
      gift_type: giftType,
      source,
      status: "Unclaimed",
      source_document: doc.path,
    };
    if (doc.file) body.receipt_file = doc.file;
    if (amount !== null && amount > 0) body.amount = amount;
    if (property) body.description_of_property = property;
    const ein = asString(doc.organization_ein);
    if (ein) body.organization_ein = ein;
    const year = asNumber(doc.tax_year);
    if (year !== null && Number.isInteger(year) && year >= 1900 && year <= 2999) {
      body.tax_year = year;
    }
    const gors = asString(doc.goods_or_services);
    if (gors) body.goods_or_services = gors;
    const donor = asString(doc.person_name);
    if (donor) body.donor = donor;
    const personPath = resolvePersonPath(doc);
    if (personPath) body.person = personPath;
    const notes = asString(doc.notes) || asString(doc.summary);
    if (notes) body.notes = notes;

    const created = homestead.records.create("charitable_receipts", body);
    homestead.records.update(doc.path, {
      ext: {
        receipts: {
          linked_resource: created.path,
          label: "Saved as a charitable receipt",
        },
      },
    });
    homestead.log(`Mirrored ${doc.path} -> ${created.path}`);
    return { created: created.path, kind: "charitable_receipt" };
  }

  return { skipped: "not_a_receipt", doc_type: docType || "unknown" };
}

function run(event) {
  const doc = event && event.record;
  return mirrorDocument(doc);
}

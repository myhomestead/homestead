// Backfills any medical or charitable documents that were already classified
// in the Documents app before Receipts was installed. Safe to run when
// Documents is not installed (returns { available: false, imported: 0 }).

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

function run() {
  let pageToken;
  let imported = 0;
  let checked = 0;

  try {
    do {
      const res = homestead.records.list("documents", {
        max_page_size: 100,
        page_token: pageToken,
      });
      const docs = (res && res.results) || [];
      for (const doc of docs) {
        checked += 1;
        const alreadyLinked = doc.ext && doc.ext.receipts && doc.ext.receipts.linked_resource;
        if (alreadyLinked) continue;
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
          if (Array.isArray(doc.people) && doc.people[0]) body.person = doc.people[0];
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
          imported += 1;
        } else if (docType === "charitable-donation-receipt") {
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
          if (Array.isArray(doc.people) && doc.people[0]) body.person = doc.people[0];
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
          imported += 1;
        }
      }
      pageToken = res && res.next_page_token;
    } while (pageToken);
  } catch (err) {
    return { available: false, imported: 0, checked: 0, reason: String(err && err.message ? err.message : err) };
  }

  return { available: true, checked, imported };
}

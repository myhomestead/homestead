// Classifies an uploaded document using Homestead Vision AI and extracts
// structured metadata (doc_type, merchant/organization, date, amount, etc.).
// Degrades gracefully when AI is off. When the Receipts app is also installed,
// updating a document with doc_type "medical-receipt" or
// "charitable-donation-receipt" automatically triggers its receipt sync.

const DOC_TYPES = [
  "medical-receipt",
  "charitable-donation-receipt",
  "tax-form",
  "insurance",
  "medical-bill",
  "lab-result",
  "prescription",
  "warranty",
  "property-tax",
  "other",
];

function normalizeDate(raw) {
  if (typeof raw !== "string" || !raw.trim()) return null;
  const trimmed = raw.trim();
  const iso = /^\d{4}-\d{2}-\d{2}$/.test(trimmed) ? `${trimmed}T12:00:00Z` : trimmed;
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? null : d.toISOString();
}

function matchPersonPath(name) {
  if (typeof name !== "string" || !name.trim()) return null;
  const target = name.trim().toLowerCase();
  const people = homestead.records.list("people", { max_page_size: 100 }).results || [];
  const matches = people.filter((p) => {
    const display = (p.display_name || p.name || "").trim().toLowerCase();
    return display && (display === target || display.includes(target) || target.includes(display));
  });
  return matches.length === 1 ? matches[0].path : null;
}

function run(event) {
  const path = (event && (event.path || (event.input && event.input.path))) || null;
  const forcedType = event && event.input && typeof event.input.doc_type === "string"
    ? event.input.doc_type
    : null;

  const doc = (event && event.record) || (path ? homestead.records.get(path) : null);
  if (!doc || !doc.path) {
    return { skipped: "missing_document" };
  }
  if (!doc.file) {
    return { skipped: "missing_file" };
  }
  const caps = homestead.ai.capabilities();
  if (!caps || !caps.available || (caps.tiers && caps.tiers.vision === false)) {
    return { skipped: "ai_unavailable", path: doc.path };
  }

  const typeHint = forcedType && DOC_TYPES.includes(forcedType)
    ? `Treat this document as doc_type "${forcedType}".`
    : `Choose the best doc_type from: ${DOC_TYPES.join(", ")}.`;

  const extracted = homestead.ai.extract({
    tier: "vision",
    blobs: [doc.file],
    system:
      "You read household documents (receipts, charity donation letters, tax forms, medical bills, insurance cards, warranties). " +
      "Extract structured metadata accurately without inventing missing numbers. " +
      "For charitable donations of goods with no stated dollar value, omit amount and fill description_of_property. " +
      "For medical receipts, set category to one of Medical, Dental, Vision, or Rx.",
    prompt: `${typeHint} Extract the title, summary, and any matching fields from this document.`,
    schema: {
      type: "object",
      required: ["doc_type", "confidence"],
      properties: {
        doc_type: { type: "string", enum: DOC_TYPES },
        confidence: { type: "number" },
        title: { type: "string" },
        summary: { type: "string" },
        merchant_or_org: { type: "string" },
        document_date: { type: "string" },
        amount: { type: "number" },
        tax_year: { type: "number" },
        category: { type: "string" },
        person_name: { type: "string" },
        organization_ein: { type: "string" },
        description_of_property: { type: "string" },
        goods_or_services: { type: "string" },
        donor_advised_fund: { type: "string" },
      },
    },
    max_tokens: 900,
  });

  const data = (extracted && extracted.data) || {};
  const matchedType = forcedType && DOC_TYPES.includes(forcedType)
    ? forcedType
    : (DOC_TYPES.includes(data.doc_type) ? data.doc_type : "other");
  const confidence = typeof data.confidence === "number"
    ? Math.max(0, Math.min(1, data.confidence))
    : 0.7;

  const patch = {
    doc_type: matchedType,
    parse_status: matchedType === "other" ? "unmatched" : "parsed",
    confidence,
  };

  if (!doc.title_edited && typeof data.title === "string" && data.title.trim()) {
    patch.title = data.title.trim();
  }
  if (typeof data.summary === "string" && data.summary.trim()) {
    patch.summary = data.summary.trim();
  }
  if (typeof data.merchant_or_org === "string" && data.merchant_or_org.trim()) {
    patch.merchant_or_org = data.merchant_or_org.trim();
  }
  const isoDate = normalizeDate(data.document_date);
  if (isoDate) patch.document_date = isoDate;
  if (typeof data.amount === "number" && Number.isFinite(data.amount) && data.amount > 0) {
    patch.amount = data.amount;
  }
  if (typeof data.tax_year === "number" && Number.isInteger(data.tax_year) && data.tax_year >= 1900 && data.tax_year <= 2999) {
    patch.tax_year = data.tax_year;
  }
  if (typeof data.category === "string" && data.category.trim()) {
    patch.category = data.category.trim();
  }
  if (typeof data.person_name === "string" && data.person_name.trim()) {
    patch.person_name = data.person_name.trim();
    const personPath = matchPersonPath(data.person_name);
    if (personPath) {
      const existing = Array.isArray(doc.people) ? doc.people : [];
      if (!existing.includes(personPath)) {
        patch.people = [...existing, personPath];
      }
    }
  }
  if (typeof data.organization_ein === "string" && data.organization_ein.trim()) {
    patch.organization_ein = data.organization_ein.trim();
  }
  if (typeof data.description_of_property === "string" && data.description_of_property.trim()) {
    patch.description_of_property = data.description_of_property.trim();
  }
  if (typeof data.goods_or_services === "string" && data.goods_or_services.trim()) {
    patch.goods_or_services = data.goods_or_services.trim();
  }
  if (typeof data.donor_advised_fund === "string" && data.donor_advised_fund.trim()) {
    patch.donor_advised_fund = data.donor_advised_fund.trim();
  }

  homestead.records.update(doc.path, patch);
  homestead.log(`Classified ${doc.path} as ${matchedType} (${Math.round(confidence * 100)}%)`);
  return {
    path: doc.path,
    doc_type: matchedType,
    parse_status: patch.parse_status,
    confidence,
  };
}

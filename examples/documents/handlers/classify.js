// Classifies an uploaded or ingested document using hub preprocessing,
// household-defined document_rules, and Homestead Vision/Fast AI.
// Also extracts upcoming deadlines (Radar) and auto-checks expected_documents.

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

const ACTION_KINDS = ["none", "due", "renewal", "expiration", "follow_up"];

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

function evaluateRules(doc, extractedText) {
  let rules = [];
  try {
    rules = homestead.records.list("document_rules", { max_page_size: 100 }).results || [];
  } catch (_) {
    return null;
  }
  const active = rules
    .filter((r) => r.enabled !== false)
    .sort((a, b) => Number(a.priority || 100) - Number(b.priority || 100));

  const senderHay = `${doc.source_sender || ""} ${doc.source_label || ""}`.toLowerCase();
  const textHay = `${doc.title || ""} ${doc.file_name || ""} ${extractedText || ""}`.toLowerCase();

  for (const rule of active) {
    const senderMatch = !rule.match_sender || senderHay.includes(String(rule.match_sender).toLowerCase());
    const textMatch = !rule.match_text || textHay.includes(String(rule.match_text).toLowerCase());
    if ((rule.match_sender || rule.match_text) && senderMatch && textMatch) {
      return rule;
    }
  }
  return null;
}

function fulfillExpectedDocuments(docPath, docType, merchant, taxYear, docDate) {
  const year =
    Number.isInteger(taxYear) && taxYear >= 2000
      ? taxYear
      : docDate
        ? new Date(docDate).getUTCFullYear()
        : null;
  if (!year || !merchant) return;
  let waiting = [];
  try {
    waiting =
      homestead.records.list("expected_documents", {
        filter: `year == ${year} && status == "waiting"`,
        max_page_size: 100,
      }).results || [];
  } catch (_) {
    return;
  }
  const normMerchant = merchant.toLowerCase();
  for (const exp of waiting) {
    const expOrg = String(exp.merchant_or_org || "").toLowerCase();
    const orgMatch = expOrg && (normMerchant.includes(expOrg) || expOrg.includes(normMerchant));
    const typeMatch = !exp.doc_type || exp.doc_type === docType;
    if (orgMatch && typeMatch) {
      homestead.records.update(exp.path, {
        status: "received",
        matched_document: docPath,
      });
      homestead.log(`Matched expected document "${exp.label}" with ${docPath}`);
      break;
    }
  }
}

function run(event) {
  const path = (event && (event.path || (event.input && event.input.path))) || null;
  const forcedType =
    event && event.input && typeof event.input.doc_type === "string" ? event.input.doc_type : null;

  const doc = (event && event.record) || (path ? homestead.records.get(path) : null);
  if (!doc || !doc.path) return { skipped: "missing_document" };
  if (!doc.file) return { skipped: "missing_file" };

  // Populate hub-extracted text & thumbnail on manual uploads too
  let extractedText = doc.extracted_text || "";
  const prePatch = {};
  try {
    const derived = homestead.blobs.inspect(doc.file);
    if (derived) {
      if (!extractedText && derived.extracted_text) {
        extractedText = derived.extracted_text;
        prePatch.extracted_text = extractedText;
      }
      if (!doc.thumbnail && derived.thumbnail_blob) {
        prePatch.thumbnail = derived.thumbnail_blob;
      }
    }
  } catch (_) {
    // preprocessing is best-effort
  }

  // Evaluate household-defined rules
  const matchedRule = evaluateRules(doc, extractedText);
  if (matchedRule) {
    if (matchedRule.assign_custom_type) prePatch.custom_type = matchedRule.assign_custom_type;
    if (Array.isArray(matchedRule.assign_tags) && matchedRule.assign_tags.length > 0) {
      const merged = Array.from(new Set([...(doc.tags || []), ...matchedRule.assign_tags]));
      prePatch.tags = merged;
    }
    if (matchedRule.assign_collection) {
      const cols = Array.from(new Set([...(doc.collections || []), matchedRule.assign_collection]));
      prePatch.collections = cols;
    }
  }

  const caps = homestead.ai.capabilities();
  if (!caps || !caps.available || (caps.tiers && caps.tiers.vision === false)) {
    if (matchedRule && matchedRule.assign_doc_type && DOC_TYPES.includes(matchedRule.assign_doc_type)) {
      prePatch.doc_type = matchedRule.assign_doc_type;
      prePatch.parse_status = "parsed";
    }
    if (Object.keys(prePatch).length > 0) {
      homestead.records.update(doc.path, prePatch);
    }
    return { skipped: "ai_unavailable", path: doc.path };
  }

  const ruleDocType =
    matchedRule && matchedRule.assign_doc_type && DOC_TYPES.includes(matchedRule.assign_doc_type)
      ? matchedRule.assign_doc_type
      : null;
  const effectiveForced = forcedType && DOC_TYPES.includes(forcedType) ? forcedType : ruleDocType;
  const typeHint = effectiveForced
    ? `Treat this document as doc_type "${effectiveForced}".`
    : `Choose the best doc_type from: ${DOC_TYPES.join(", ")}.`;
  const textSnippet = extractedText ? `\n\nExtracted text preview:\n${extractedText.slice(0, 4000)}` : "";
  const extraHint = matchedRule && matchedRule.extraction_prompt ? `\nHousehold rule hint: ${matchedRule.extraction_prompt}` : "";

  const extracted = homestead.ai.extract({
    tier: "vision",
    blobs: [doc.file],
    system:
      "You read household documents (receipts, charity donation letters, tax forms, medical bills, insurance policies, warranties, lab results). " +
      "Extract structured metadata accurately without inventing numbers. " +
      "If there is a renewal date, expiration date, or payment due date, populate action_date (YYYY-MM-DD), action_kind, and action_summary. " +
      "For medical receipts, set category to one of Medical, Dental, Vision, or Rx.",
    prompt: `${typeHint} Extract the title, summary, and any matching fields from this document.${extraHint}${textSnippet}`,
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
        action_date: { type: "string" },
        action_kind: { type: "string", enum: ACTION_KINDS },
        action_summary: { type: "string" },
      },
    },
    max_tokens: 1000,
  });

  const data = (extracted && extracted.data) || {};
  const matchedType = effectiveForced || (DOC_TYPES.includes(data.doc_type) ? data.doc_type : "other");
  const confidence =
    typeof data.confidence === "number" ? Math.max(0, Math.min(1, data.confidence)) : 0.7;

  const patch = {
    ...prePatch,
    doc_type: matchedType,
    parse_status: matchedType === "other" ? "unmatched" : "parsed",
    confidence,
  };
  if (doc.review_status !== "confirmed") {
    patch.review_status =
      confidence >= 0.85 && matchedType !== "other" && matchedType !== "unknown"
        ? "auto_filed"
        : "needs_review";
  }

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
      if (!existing.includes(personPath)) patch.people = [...existing, personPath];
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
  const actionDate = normalizeDate(data.action_date);
  if (actionDate) {
    patch.action_date = actionDate;
    patch.action_kind = ACTION_KINDS.includes(data.action_kind) ? data.action_kind : "follow_up";
    if (typeof data.action_summary === "string" && data.action_summary.trim()) {
      patch.action_summary = data.action_summary.trim();
    }
    if (!doc.action_status) patch.action_status = "open";
  }

  homestead.records.update(doc.path, patch);
  fulfillExpectedDocuments(
    doc.path,
    matchedType,
    patch.merchant_or_org || doc.merchant_or_org,
    patch.tax_year || doc.tax_year,
    patch.document_date || doc.document_date,
  );
  homestead.log(`Classified ${doc.path} as ${matchedType} (${Math.round(confidence * 100)}%)`);
  return {
    path: doc.path,
    doc_type: matchedType,
    parse_status: patch.parse_status,
    review_status: patch.review_status || doc.review_status,
    confidence,
  };
}

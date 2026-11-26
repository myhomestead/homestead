// Suggests related documents (same merchant/group within 45 days) and manages
// Case File links via homestead.links (Task 28).

function run(event) {
  const input = (event && event.input) || {};
  if (input.action === "link_case" && input.case_path && input.doc_path) {
    homestead.links.create(input.case_path, "contains", input.doc_path);
    return { linked: true, case_path: input.case_path, doc_path: input.doc_path };
  }
  if (input.action === "unlink_case" && input.case_path && input.doc_path) {
    homestead.links.delete(input.case_path, "contains", input.doc_path);
    return { unlinked: true };
  }
  if (input.action === "list_links" && input.path) {
    return homestead.links.list(input.path);
  }

  const doc = (event && event.record) || (input.path ? homestead.records.get(input.path) : null);
  if (!doc || !doc.path || !doc.merchant_or_org) return { skipped: "no_merchant" };

  const all = homestead.records.list("documents", { max_page_size: 200 }).results || [];
  const docTs = doc.document_date ? Date.parse(doc.document_date) : Date.parse(doc.create_time || "");
  const windowMs = 45 * 24 * 60 * 60 * 1000;
  const targetOrg = doc.merchant_or_org.toLowerCase();

  const suggestions = [];
  for (const other of all) {
    if (other.path === doc.path) continue;
    const sameGroup = doc.group_key && other.group_key && doc.group_key === other.group_key;
    const otherOrg = String(other.merchant_or_org || "").toLowerCase();
    const sameOrg = otherOrg && (otherOrg === targetOrg || otherOrg.includes(targetOrg) || targetOrg.includes(otherOrg));
    if (!sameGroup && !sameOrg) continue;
    const otherTs = other.document_date ? Date.parse(other.document_date) : Date.parse(other.create_time || "");
    if (!sameGroup && !Number.isNaN(docTs) && !Number.isNaN(otherTs) && Math.abs(docTs - otherTs) > windowMs) {
      continue;
    }
    suggestions.push({
      path: other.path,
      title: other.title,
      reason: sameGroup ? "Same email thread" : `Same issuer (${other.merchant_or_org})`,
    });
    if (suggestions.length >= 5) break;
  }

  if (suggestions.length > 0) {
    homestead.records.update(doc.path, {
      ext: { documents: { suggested_links: suggestions } },
    });
  }
  return { path: doc.path, suggestions: suggestions.length };
}

// Accepts quick shopping notes (e.g. "oat milk, eggs, cilantro") dropped into
// the Universal Household Inbox and creates `grocery_items` records so the
// `categorize` trigger sorts them into store aisles automatically.

function splitItems(raw) {
  const cleaned = raw
    .replace(/^#[\w-]+\s*/i, "")
    .replace(/^(add|buy|get|need|pick up)\s+/i, "")
    .replace(/\s+to\s+(the\s+)?(grocery|shopping)\s+list$/i, "");
  return cleaned
    .split(/[\n,;]+|\s+and\s+/i)
    .map((s) => s.replace(/^[-*•\d.)\s]+/, "").trim())
    .filter((s) => s.length > 0 && s.length <= 120);
}

function run(event) {
  const input = (event && event.input) || {};
  const text = typeof input.text === "string" ? input.text.trim() : "";
  if (!text) {
    return { skipped: "empty_text" };
  }
  const items = splitItems(text);
  const created = [];
  for (const name of items.slice(0, 25)) {
    const rec = homestead.records.create("grocery_items", {
      item: name,
      checked: false,
    });
    created.push(rec.path);
  }
  homestead.log(`Added ${created.length} grocery item(s) from inbox`);
  return { added: created.length, records: created };
}

// Suggests a store aisle for newly added grocery items when AI is available on
// your Homestead. Degrades gracefully with zero errors when AI is off.

const AISLES = [
  "Produce",
  "Dairy",
  "Bakery",
  "Meat & Seafood",
  "Pantry",
  "Frozen",
  "Beverages",
  "Household",
  "Other",
];

function run(event) {
  const record = event && event.record;
  if (!record || typeof record.item !== "string" || !record.item.trim()) {
    return { skipped: "missing_item" };
  }
  if (typeof record.aisle === "string" && record.aisle.trim().length > 0) {
    return { skipped: "aisle_present", aisle: record.aisle.trim() };
  }
  if (!homestead.ai.available()) {
    return { skipped: "ai_unavailable" };
  }
  const result = homestead.ai.classify({
    text: record.item.trim(),
    labels: AISLES,
    context: "Choose the most likely grocery store aisle for this shopping list item.",
    tier: "fast",
  });
  if (!result || typeof result.label !== "string" || !result.label.trim()) {
    return { skipped: "no_label" };
  }
  homestead.records.update(event.path, { aisle: result.label });
  homestead.log(`Categorized "${record.item}" -> ${result.label}`);
  return {
    categorized: true,
    path: event.path,
    aisle: result.label,
    confidence: result.confidence,
  };
}

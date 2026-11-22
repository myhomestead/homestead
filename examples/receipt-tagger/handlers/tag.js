// Tags each new receipt with a category, kept in the app's own field
// (ext.receipt_tagger). It needs only receipts:extend: it never changes a
// receipt's own fields.
const DEFAULT_RULES = {
  groceries: ["costco", "safeway", "trader joe", "whole foods", "kroger"],
  dining: ["cafe", "pizza", "restaurant", "coffee"],
  gas: ["shell", "chevron", "exxon", "arco"],
};

function categorize(merchant, rules) {
  const m = (merchant || "").toLowerCase();
  for (const [category, words] of Object.entries(rules)) {
    if (words.some((w) => m.includes(w))) return category;
  }
  return "other";
}

function run(event) {
  const rules = homestead.state.get().rules || DEFAULT_RULES;
  const category = categorize(event.record.merchant, rules);
  homestead.records.update(event.path, { ext: { receipt_tagger: { category } } });
  return { path: event.path, category };
}

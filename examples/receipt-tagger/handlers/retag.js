// Tags every receipt again, after the rules change. Run from the page.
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
  let changed = 0;
  let page;
  do {
    const res = homestead.records.list("receipts", { max_page_size: 200, page_token: page });
    for (const r of res.results) {
      const category = categorize(r.merchant, rules);
      if (!r.ext || !r.ext.receipt_tagger || r.ext.receipt_tagger.category !== category) {
        homestead.records.update(r.path, { ext: { receipt_tagger: { category } } });
        changed += 1;
      }
    }
    page = res.next_page_token;
  } while (page);
  return { changed };
}

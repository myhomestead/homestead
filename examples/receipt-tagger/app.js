import { connect } from "/_homestead/sdk.js";

const homestead = await connect();
const status = document.getElementById("status");

async function load() {
  const start = new Date();
  start.setDate(1);
  start.setHours(0, 0, 0, 0);
  const { results } = await homestead.records.list("receipts", {
    filter: `purchase_time >= timestamp("${start.toISOString()}")`,
    max_page_size: 500,
  });
  const totals = {};
  let currency = "USD";
  for (const r of results) {
    const c = (r.ext && r.ext.receipt_tagger && r.ext.receipt_tagger.category) || "untagged";
    totals[c] = (totals[c] || 0) + ((r.total && r.total.amount) || 0);
    if (r.total && r.total.currency_code) currency = r.total.currency_code;
  }
  const money = new Intl.NumberFormat(undefined, { style: "currency", currency });
  document.getElementById("totals").replaceChildren(
    ...Object.entries(totals)
      .sort((a, b) => b[1] - a[1])
      .map(([c, amount]) => {
        const tr = document.createElement("tr");
        const name = document.createElement("th");
        name.textContent = c;
        const value = document.createElement("td");
        value.textContent = money.format(amount);
        tr.append(name, value);
        return tr;
      }),
  );
}

document.getElementById("retag").addEventListener("click", async () => {
  status.textContent = "Tagging…";
  const run = await homestead.runHandler("retag");
  status.textContent = run.error ? run.error : `Updated ${run.result.changed} receipts.`;
  await load();
});

await load();

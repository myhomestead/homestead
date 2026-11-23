import { connect } from "/_homestead/sdk.js";

const homestead = await connect();
const status = document.getElementById("status");
const totalsCard = document.getElementById("totals-card");
const totalsBody = document.getElementById("totals");
const emptyEl = document.getElementById("empty");

async function load() {
  const start = new Date();
  start.setDate(1);
  start.setHours(0, 0, 0, 0);
  const results = await homestead.records.listAll("receipts", {
    filter: `purchase_time >= timestamp("${start.toISOString()}")`,
  });
  const totals = {};
  let currency = "USD";
  for (const r of results) {
    const c = (r.ext && r.ext.receipt_tagger && r.ext.receipt_tagger.category) || "untagged";
    totals[c] = (totals[c] || 0) + ((r.total && r.total.amount) || 0);
    if (r.total && r.total.currency_code) currency = r.total.currency_code;
  }
  const entries = Object.entries(totals).sort((a, b) => b[1] - a[1]);
  totalsCard.hidden = entries.length === 0;
  emptyEl.hidden = entries.length > 0;
  const money = new Intl.NumberFormat(undefined, { style: "currency", currency });
  totalsBody.replaceChildren(
    ...entries.map(([c, amount]) => {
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
  const run = await homestead.handlers.run("retag");
  status.textContent = run.error ? run.error : `Updated ${run.result.changed} receipts.`;
  await load();
});

await load();

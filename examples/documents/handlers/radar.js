// Weekly Deadline & Renewal Radar + Year-over-Year Expected Documents Seeder (Task 27).

const RECURRING_TYPES = new Set([
  "tax-form",
  "property-tax",
  "insurance",
  "charitable-donation-receipt",
]);

function seedExpectedYear(targetYear) {
  const prevYear = targetYear - 1;
  const docs = homestead.records.list("documents", { max_page_size: 500 }).results || [];
  const existing =
    homestead.records.list("expected_documents", {
      filter: `year == ${targetYear}`,
      max_page_size: 200,
    }).results || [];
  const existingKeys = new Set(
    existing.map((e) => `${(e.doc_type || "").toLowerCase()}|${(e.merchant_or_org || "").toLowerCase()}`),
  );

  let created = 0;
  for (const doc of docs) {
    if (!RECURRING_TYPES.has(doc.doc_type)) continue;
    const docYear =
      Number.isInteger(doc.tax_year)
        ? doc.tax_year
        : doc.document_date
          ? new Date(doc.document_date).getUTCFullYear()
          : null;
    if (docYear !== prevYear) continue;
    const org = String(doc.merchant_or_org || doc.title || "").trim();
    if (!org) continue;
    const key = `${doc.doc_type.toLowerCase()}|${org.toLowerCase()}`;
    if (existingKeys.has(key)) continue;
    existingKeys.add(key);

    const arrival = doc.create_time || doc.document_date;
    const expectedMonth = arrival ? new Date(arrival).getUTCMonth() + 1 : 2;
    const body = {
      label: `${doc.doc_type.replace(/-/g, " ")} — ${org}`,
      year: targetYear,
      doc_type: doc.doc_type,
      merchant_or_org: org,
      expected_month: expectedMonth,
      status: "waiting",
      seeded_from: doc.path,
    };
    if (Array.isArray(doc.people) && doc.people.length > 0) {
      body.person = doc.people[0];
    }
    homestead.records.create("expected_documents", body);
    created += 1;
  }
  homestead.log(`Seeded ${created} expected documents for ${targetYear} from ${prevYear}.`);
  return { year: targetYear, created };
}

function runRadar() {
  const now = Date.now();
  const horizonMs = 60 * 24 * 60 * 60 * 1000;
  const docs = homestead.records.list("documents", { max_page_size: 500 }).results || [];
  const upcoming = [];
  for (const d of docs) {
    if (!d.action_date || d.action_status === "done" || d.action_status === "dismissed") continue;
    const ts = Date.parse(d.action_date);
    if (Number.isNaN(ts)) continue;
    if (ts <= now + horizonMs) {
      upcoming.push({
        path: d.path,
        title: d.title,
        action_date: d.action_date,
        action_kind: d.action_kind || "follow_up",
        action_summary: d.action_summary || d.title,
        overdue: ts < now,
      });
    }
  }
  upcoming.sort((a, b) => Date.parse(a.action_date) - Date.parse(b.action_date));
  homestead.state.update({
    radar_updated_time: new Date(now).toISOString(),
    upcoming_count: upcoming.length,
    upcoming_deadlines: upcoming.slice(0, 25),
  });
  return { upcoming_count: upcoming.length, upcoming };
}

function run(event) {
  const input = (event && event.input) || {};
  if (input.action === "seed_expected_year") {
    const yr = Number(input.year || new Date().getUTCFullYear());
    return seedExpectedYear(yr);
  }
  return runRadar();
}

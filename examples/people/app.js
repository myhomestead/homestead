import { connect } from "/_homestead/sdk.js";

const $ = (id) => document.getElementById(id);

let hs = null;
let contacts = [];
let households = [];
let relationships = [];
let accounts = [];
let activeTab = "people";
let favoritesOnly = false;
let searchQuery = "";
let editingContactPath = null;
let viewingContactPath = null;
let editingHouseholdPath = null;
let pendingImportRows = [];

function toast(msg) {
  const region = $("toast-region");
  const el = document.createElement("div");
  el.className = "toast";
  el.textContent = msg;
  region.appendChild(el);
  setTimeout(() => el.remove(), 3200);
}

function showError(msg) {
  $("error").textContent = msg || "";
}

function contactByPath(path) {
  return contacts.find((c) => c.path === path) || null;
}

function accountByPath(path) {
  return accounts.find((a) => a.path === path) || null;
}

function formatAddress(h) {
  const lines = [];
  if (h.line1) lines.push(h.line1);
  if (h.line2) lines.push(h.line2);
  const cityState = [h.city, h.state].filter(Boolean).join(", ");
  const line3 = [cityState, h.postal_code].filter(Boolean).join(" ");
  if (line3) lines.push(line3);
  if (h.country) lines.push(h.country);
  return lines.join("\n");
}

function householdsForContact(contactPath) {
  return households.filter(
    (h) => Array.isArray(h.members) && h.members.includes(contactPath),
  );
}

function relationshipsForContact(contactPath) {
  const out = [];
  for (const r of relationships) {
    if (r.person_a === contactPath) {
      const other = contactByPath(r.person_b);
      if (!other) continue;
      const label =
        r.kind === "parent" ? "Child" : r.kind === "partner" ? "Partner" : "Sibling";
      out.push({ rel: r, label, other });
    } else if (r.person_b === contactPath) {
      const other = contactByPath(r.person_a);
      if (!other) continue;
      const label =
        r.kind === "parent" ? "Parent" : r.kind === "partner" ? "Partner" : "Sibling";
      out.push({ rel: r, label, other });
    }
  }
  return out;
}

function matchesSearch(haystack) {
  const q = searchQuery.trim().toLowerCase();
  if (!q) return true;
  return haystack.toLowerCase().includes(q);
}

function render() {
  $("people-view").hidden = activeTab !== "people";
  $("households-view").hidden = activeTab !== "households";
  $("tab-people").classList.toggle("active", activeTab === "people");
  $("tab-people").setAttribute("aria-pressed", String(activeTab === "people"));
  $("tab-households").classList.toggle("active", activeTab === "households");
  $("tab-households").setAttribute("aria-pressed", String(activeTab === "households"));
  $("add-primary-btn").textContent =
    activeTab === "people" ? "+ Add person" : "+ Add household";
  $("favorites-toggle").hidden = activeTab !== "people";

  if (activeTab === "people") {
    renderPeople();
  } else {
    renderHouseholds();
  }

  if ($("detail-dialog").open && viewingContactPath) {
    const current = contactByPath(viewingContactPath);
    if (current) {
      renderDetail(current);
    } else {
      $("detail-dialog").close();
    }
  }
}

function renderPeople() {
  const grid = $("people-grid");
  grid.innerHTML = "";

  const filtered = contacts
    .filter((c) => (!favoritesOnly || Boolean(c.favorite)))
    .filter((c) => {
      const hhText = householdsForContact(c.path)
        .map((h) => [h.name, h.city, h.state].filter(Boolean).join(" "))
        .join(" ");
      const blob = [
        c.name,
        ...(Array.isArray(c.aliases) ? c.aliases : []),
        c.email,
        c.phone,
        c.notes,
        hhText,
      ]
        .filter(Boolean)
        .join(" ");
      return matchesSearch(blob);
    })
    .sort((a, b) => {
      const favDiff = Number(Boolean(b.favorite)) - Number(Boolean(a.favorite));
      if (favDiff !== 0) return favDiff;
      return (a.name || "").localeCompare(b.name || "");
    });

  $("count-pill").hidden = false;
  $("count-pill").textContent = `${filtered.length} ${filtered.length === 1 ? "person" : "people"}`;
  $("people-empty").hidden = filtered.length > 0;

  for (const c of filtered) {
    const card = document.createElement("article");
    card.className = "hs-card person-card";
    card.tabIndex = 0;

    const head = document.createElement("div");
    head.className = "card-header";
    const title = document.createElement("h2");
    title.className = "card-title";
    title.textContent = c.name;
    const star = document.createElement("button");
    star.type = "button";
    star.className = `star-btn${c.favorite ? " starred" : ""}`;
    star.textContent = c.favorite ? "★" : "☆";
    star.setAttribute("aria-label", c.favorite ? "Remove from favorites" : "Add to favorites");
    star.addEventListener("click", async (ev) => {
      ev.stopPropagation();
      try {
        await hs.records.update(c.path, { favorite: !c.favorite });
        await refresh();
      } catch (err) {
        showError(err.message);
      }
    });
    head.append(title, star);
    card.appendChild(head);

    if (Array.isArray(c.aliases) && c.aliases.length > 0) {
      const p = document.createElement("p");
      p.className = "meta-line";
      p.textContent = `Also: ${c.aliases.join(", ")}`;
      card.appendChild(p);
    }

    const contactLine = [c.phone, c.email].filter(Boolean).join(" · ");
    if (contactLine) {
      const p = document.createElement("p");
      p.className = "meta-line";
      p.textContent = contactLine;
      card.appendChild(p);
    }

    const pills = document.createElement("div");
    pills.className = "pill-row";
    if (c.account) {
      const acct = accountByPath(c.account);
      const pill = document.createElement("span");
      pill.className = "hs-pill";
      pill.textContent = acct ? `Account: ${acct.display_name || acct.id}` : "Homestead member";
      pills.appendChild(pill);
    }
    for (const h of householdsForContact(c.path)) {
      const pill = document.createElement("span");
      pill.className = "hs-pill";
      pill.textContent = h.name;
      pills.appendChild(pill);
    }
    if (pills.childElementCount > 0) {
      card.appendChild(pills);
    }

    card.addEventListener("click", () => openDetail(c.path));
    card.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter" || ev.key === " ") {
        ev.preventDefault();
        openDetail(c.path);
      }
    });
    grid.appendChild(card);
  }
}

function renderHouseholds() {
  const grid = $("households-grid");
  grid.innerHTML = "";

  const filtered = households
    .filter((h) => {
      const memberNames = (h.members || [])
        .map((p) => contactByPath(p)?.name)
        .filter(Boolean)
        .join(" ");
      const blob = [h.name, h.line1, h.city, h.state, h.postal_code, h.wifi_network, memberNames]
        .filter(Boolean)
        .join(" ");
      return matchesSearch(blob);
    })
    .sort((a, b) => (a.name || "").localeCompare(b.name || ""));

  $("count-pill").hidden = false;
  $("count-pill").textContent = `${filtered.length} ${filtered.length === 1 ? "household" : "households"}`;
  $("households-empty").hidden = filtered.length > 0;

  for (const h of filtered) {
    const card = document.createElement("article");
    card.className = "hs-card household-card";
    card.tabIndex = 0;

    const title = document.createElement("h2");
    title.className = "card-title";
    title.textContent = h.name;
    card.appendChild(title);

    const memberNames = (h.members || [])
      .map((p) => contactByPath(p)?.name)
      .filter(Boolean);
    if (memberNames.length > 0) {
      const p = document.createElement("p");
      p.className = "meta-line";
      p.textContent = memberNames.join(", ");
      card.appendChild(p);
    }

    const addr = formatAddress(h);
    if (addr) {
      const p = document.createElement("p");
      p.className = "meta-line address-lines";
      p.textContent = addr;
      card.appendChild(p);
    }

    if (h.wifi_network) {
      const pill = document.createElement("span");
      pill.className = "hs-pill";
      pill.textContent = `Wi-Fi: ${h.wifi_network}`;
      card.appendChild(pill);
    }

    card.addEventListener("click", () => openHouseholdDialog(h.path));
    card.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter" || ev.key === " ") {
        ev.preventDefault();
        openHouseholdDialog(h.path);
      }
    });
    grid.appendChild(card);
  }
}

function populateAccountSelect(selectedValue) {
  const sel = $("pf-account");
  sel.innerHTML = "";
  const none = document.createElement("option");
  none.value = "";
  none.textContent = "None";
  sel.appendChild(none);
  for (const acct of accounts) {
    const opt = document.createElement("option");
    opt.value = acct.path;
    opt.textContent = acct.display_name || acct.id || acct.path;
    sel.appendChild(opt);
  }
  sel.value = selectedValue || "";
}

function openPersonDialog(path = null) {
  editingContactPath = path;
  const existing = path ? contactByPath(path) : null;
  $("person-dialog-title").textContent = existing ? "Edit Person" : "Add Person";
  $("pf-name").value = existing?.name || "";
  $("pf-aliases").value = Array.isArray(existing?.aliases) ? existing.aliases.join(", ") : "";
  $("pf-email").value = existing?.email || "";
  $("pf-phone").value = existing?.phone || "";
  $("pf-birthday").value = existing?.birthday || "";
  $("pf-notes").value = existing?.notes || "";
  $("pf-favorite").checked = Boolean(existing?.favorite);
  populateAccountSelect(existing?.account || "");
  $("pf-error").textContent = "";
  $("person-dialog").showModal();
  $("pf-name").focus();
}

function openDetail(path) {
  const c = contactByPath(path);
  if (!c) return;
  viewingContactPath = path;
  renderDetail(c);
  $("detail-dialog").showModal();
}

function renderDetail(c) {
  $("detail-name").textContent = c.name;
  $("detail-fav-btn").textContent = c.favorite ? "★" : "☆";
  $("detail-fav-btn").classList.toggle("starred", Boolean(c.favorite));

  const meta = $("detail-meta");
  meta.innerHTML = "";
  const rows = [];
  if (Array.isArray(c.aliases) && c.aliases.length > 0) {
    rows.push(["Aliases", c.aliases.join(", ")]);
  }
  if (c.email) rows.push(["Email", c.email]);
  if (c.phone) rows.push(["Phone", c.phone]);
  if (c.birthday) rows.push(["Birthday", c.birthday]);
  if (c.account) {
    const acct = accountByPath(c.account);
    rows.push(["Homestead account", acct ? acct.display_name || acct.path : c.account]);
  }
  if (c.notes) rows.push(["Notes", c.notes]);

  if (rows.length === 0) {
    const p = document.createElement("p");
    p.className = "hs-muted";
    p.textContent = "No extra details yet.";
    meta.appendChild(p);
  } else {
    for (const [label, value] of rows) {
      const p = document.createElement("p");
      p.className = "meta-line";
      const strong = document.createElement("strong");
      strong.textContent = `${label}: `;
      p.append(strong, document.createTextNode(value));
      meta.appendChild(p);
    }
  }

  const hhContainer = $("detail-households");
  hhContainer.innerHTML = "";
  const memberHouseholds = householdsForContact(c.path);
  if (memberHouseholds.length === 0) {
    const p = document.createElement("p");
    p.className = "hs-muted";
    p.textContent = "Not assigned to a household yet.";
    hhContainer.appendChild(p);
  } else {
    for (const h of memberHouseholds) {
      const box = document.createElement("div");
      box.className = "address-box";
      const info = document.createElement("div");
      const title = document.createElement("strong");
      title.textContent = h.name;
      info.appendChild(title);
      const addr = formatAddress(h);
      if (addr) {
        const lines = document.createElement("div");
        lines.className = "address-lines";
        lines.textContent = addr;
        info.appendChild(lines);
      }
      if (h.wifi_network) {
        const wifi = document.createElement("div");
        wifi.className = "meta-line";
        wifi.textContent = `Wi-Fi: ${h.wifi_network}`;
        info.appendChild(wifi);
      }
      box.appendChild(info);

      if (addr) {
        const copyBtn = document.createElement("button");
        copyBtn.type = "button";
        copyBtn.className = "hs-btn small-btn";
        copyBtn.textContent = "Copy address";
        copyBtn.addEventListener("click", async () => {
          try {
            await navigator.clipboard.writeText(addr);
            toast("Address copied");
          } catch {
            toast("Could not copy to clipboard");
          }
        });
        box.appendChild(copyBtn);
      }
      hhContainer.appendChild(box);
    }
  }

  const relList = $("detail-relationships");
  relList.innerHTML = "";
  const rels = relationshipsForContact(c.path);
  $("detail-relationships-empty").hidden = rels.length > 0;
  for (const { rel, label, other } of rels) {
    const li = document.createElement("li");
    li.className = "hs-row header-row";
    const span = document.createElement("span");
    span.textContent = `${label}: ${other.name}`;
    const rm = document.createElement("button");
    rm.type = "button";
    rm.className = "hs-btn small-btn";
    rm.textContent = "Remove";
    rm.addEventListener("click", async () => {
      try {
        await hs.records.delete(rel.path);
        await refresh();
      } catch (err) {
        showError(err.message);
      }
    });
    li.append(span, rm);
    relList.appendChild(li);
  }

  const relOther = $("rel-other");
  relOther.innerHTML = "";
  const candidates = contacts
    .filter((other) => other.path !== c.path)
    .sort((a, b) => (a.name || "").localeCompare(b.name || ""));
  if (candidates.length === 0) {
    const opt = document.createElement("option");
    opt.value = "";
    opt.textContent = "Add another person first";
    relOther.appendChild(opt);
  } else {
    for (const other of candidates) {
      const opt = document.createElement("option");
      opt.value = other.path;
      opt.textContent = other.name;
      relOther.appendChild(opt);
    }
  }
}

function openHouseholdDialog(path = null) {
  editingHouseholdPath = path;
  const existing = path ? households.find((h) => h.path === path) : null;
  $("household-dialog-title").textContent = existing ? "Edit Household" : "Add Household";
  $("hf-name").value = existing?.name || "";
  $("hf-line1").value = existing?.line1 || "";
  $("hf-line2").value = existing?.line2 || "";
  $("hf-city").value = existing?.city || "";
  $("hf-state").value = existing?.state || "";
  $("hf-postal").value = existing?.postal_code || "";
  $("hf-country").value = existing?.country || "";
  $("hf-wifi").value = existing?.wifi_network || "";
  $("hf-delete").hidden = !existing;
  $("hf-error").textContent = "";

  const selected = new Set(existing?.members || []);
  const picker = $("hf-members");
  picker.innerHTML = "";
  const sorted = [...contacts].sort((a, b) => (a.name || "").localeCompare(b.name || ""));
  if (sorted.length === 0) {
    const p = document.createElement("span");
    p.className = "hs-muted";
    p.textContent = "Add people first to assign them to this household.";
    picker.appendChild(p);
  } else {
    for (const c of sorted) {
      const label = document.createElement("label");
      label.className = "member-chip";
      const cb = document.createElement("input");
      cb.type = "checkbox";
      cb.value = c.path;
      cb.checked = selected.has(c.path);
      label.append(cb, document.createTextNode(c.name));
      picker.appendChild(label);
    }
  }

  $("household-dialog").showModal();
  $("hf-name").focus();
}

function parseCsv(text) {
  const rows = [];
  let row = [];
  let field = "";
  let inQuotes = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (inQuotes) {
      if (ch === '"') {
        if (text[i + 1] === '"') {
          field += '"';
          i++;
        } else {
          inQuotes = false;
        }
      } else {
        field += ch;
      }
    } else if (ch === '"') {
      inQuotes = true;
    } else if (ch === ",") {
      row.push(field.trim());
      field = "";
    } else if (ch === "\n" || ch === "\r") {
      if (ch === "\r" && text[i + 1] === "\n") i++;
      row.push(field.trim());
      if (row.some((v) => v.length > 0)) rows.push(row);
      row = [];
      field = "";
    } else {
      field += ch;
    }
  }
  if (field.length > 0 || row.length > 0) {
    row.push(field.trim());
    if (row.some((v) => v.length > 0)) rows.push(row);
  }
  if (rows.length < 2) return [];
  const headers = rows[0].map((h) => h.toLowerCase().replace(/\s+/g, "_"));
  return rows.slice(1).map((cols) => {
    const obj = {};
    headers.forEach((h, idx) => {
      if (cols[idx]) obj[h] = cols[idx];
    });
    return obj;
  });
}

function csvCell(value) {
  const str = String(value ?? "");
  if (/[",\n\r]/.test(str)) {
    return `"${str.replace(/"/g, '""')}"`;
  }
  return str;
}

function downloadCsv(filename, headers, rows) {
  const lines = [headers.map(csvCell).join(",")];
  for (const r of rows) {
    lines.push(headers.map((h) => csvCell(r[h])).join(","));
  }
  const blob = new Blob([lines.join("\n")], { type: "text/csv;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}

function exportPeopleCsv(combineHouseholds) {
  const headers = [
    "name",
    "aliases",
    "email",
    "phone",
    "birthday",
    "partner",
    "household",
    "line1",
    "line2",
    "city",
    "state",
    "postal_code",
    "country",
    "notes",
  ];
  const rows = [];

  if (combineHouseholds) {
    const covered = new Set();
    for (const h of households) {
      const members = (h.members || []).map(contactByPath).filter(Boolean);
      if (members.length === 0) continue;
      members.forEach((m) => covered.add(m.path));
      rows.push({
        name: members.map((m) => m.name).join(" & "),
        aliases: "",
        email: members.map((m) => m.email).filter(Boolean).join("; "),
        phone: members.map((m) => m.phone).filter(Boolean).join("; "),
        birthday: "",
        partner: "",
        household: h.name,
        line1: h.line1 || "",
        line2: h.line2 || "",
        city: h.city || "",
        state: h.state || "",
        postal_code: h.postal_code || "",
        country: h.country || "",
        notes: "",
      });
    }
    for (const c of contacts) {
      if (covered.has(c.path)) continue;
      rows.push(contactToExportRow(c));
    }
  } else {
    for (const c of contacts) {
      rows.push(contactToExportRow(c));
    }
  }

  downloadCsv("people.csv", headers, rows);
  toast(`Exported ${rows.length} row${rows.length === 1 ? "" : "s"}`);
}

function contactToExportRow(c) {
  const hh = householdsForContact(c.path)[0] || null;
  const partner = relationshipsForContact(c.path).find((r) => r.label === "Partner")?.other;
  return {
    name: c.name || "",
    aliases: Array.isArray(c.aliases) ? c.aliases.join("; ") : "",
    email: c.email || "",
    phone: c.phone || "",
    birthday: c.birthday || "",
    partner: partner ? partner.name : "",
    household: hh ? hh.name : "",
    line1: hh?.line1 || "",
    line2: hh?.line2 || "",
    city: hh?.city || "",
    state: hh?.state || "",
    postal_code: hh?.postal_code || "",
    country: hh?.country || "",
    notes: c.notes || "",
  };
}

async function runCsvImport(rows) {
  const createdByName = new Map();
  for (const c of contacts) {
    createdByName.set((c.name || "").trim().toLowerCase(), c.path);
  }

  let createdCount = 0;
  for (const row of rows) {
    if (!row.name) continue;
    const key = row.name.trim().toLowerCase();
    let path = createdByName.get(key);
    if (!path) {
      const body = { name: row.name.trim() };
      if (row.aliases) {
        body.aliases = row.aliases
          .split(/[;,]/)
          .map((s) => s.trim())
          .filter(Boolean);
      }
      if (row.email) body.email = row.email;
      if (row.phone) body.phone = row.phone;
      if (row.birthday) body.birthday = row.birthday;
      if (row.notes) body.notes = row.notes;
      const created = await hs.records.create("contacts", body);
      path = created.path;
      createdByName.set(key, path);
      createdCount++;
    }
  }

  // Group household rows by household name or address line1.
  const hhGroups = new Map();
  for (const row of rows) {
    if (!row.name) continue;
    const hhKey = row.household || (row.line1 ? `${row.name} Home` : "");
    if (!hhKey) continue;
    const personPath = createdByName.get(row.name.trim().toLowerCase());
    if (!personPath) continue;
    const entry = hhGroups.get(hhKey) || {
      name: hhKey,
      members: new Set(),
      line1: row.line1 || "",
      line2: row.line2 || "",
      city: row.city || "",
      state: row.state || "",
      postal_code: row.postal_code || "",
      country: row.country || "",
    };
    entry.members.add(personPath);
    hhGroups.set(hhKey, entry);
  }

  for (const entry of hhGroups.values()) {
    const body = {
      name: entry.name,
      members: [...entry.members],
    };
    for (const k of ["line1", "line2", "city", "state", "postal_code", "country"]) {
      if (entry[k]) body[k] = entry[k];
    }
    await hs.records.create("households", body);
  }

  // Create partner links where both people exist.
  const linkedPairs = new Set();
  for (const row of rows) {
    if (!row.name || !row.partner) continue;
    const a = createdByName.get(row.name.trim().toLowerCase());
    const b = createdByName.get(row.partner.trim().toLowerCase());
    if (!a || !b || a === b) continue;
    const pairKey = [a, b].sort().join("|");
    if (linkedPairs.has(pairKey)) continue;
    linkedPairs.add(pairKey);
    await hs.records.create("person_relationships", {
      person_a: a,
      person_b: b,
      kind: "partner",
    });
  }

  await refresh();
  toast(`Imported ${createdCount} ${createdCount === 1 ? "person" : "people"}`);
}

async function refresh() {
  const [cList, hList, rList, aList] = await Promise.all([
    hs.records.listAll("contacts"),
    hs.records.listAll("households"),
    hs.records.listAll("person_relationships"),
    hs.records.listAll("people").catch(() => []),
  ]);
  contacts = cList;
  households = hList;
  relationships = rList;
  accounts = aList;
  render();
}

function wireEvents() {
  $("tab-people").addEventListener("click", () => {
    activeTab = "people";
    render();
  });
  $("tab-households").addEventListener("click", () => {
    activeTab = "households";
    render();
  });
  $("favorites-toggle").addEventListener("click", () => {
    favoritesOnly = !favoritesOnly;
    $("favorites-toggle").setAttribute("aria-pressed", String(favoritesOnly));
    $("favorites-toggle").classList.toggle("hs-btn-primary", favoritesOnly);
    render();
  });
  $("search-input").addEventListener("input", (ev) => {
    searchQuery = ev.target.value;
    render();
  });
  $("add-primary-btn").addEventListener("click", () => {
    if (activeTab === "people") {
      openPersonDialog(null);
    } else {
      openHouseholdDialog(null);
    }
  });

  // Actions menu
  const menuBtn = $("menu-btn");
  const menu = $("actions-menu");
  menuBtn.addEventListener("click", (ev) => {
    ev.stopPropagation();
    const open = menu.hidden;
    menu.hidden = !open;
    menuBtn.setAttribute("aria-expanded", String(open));
  });
  document.addEventListener("click", () => {
    menu.hidden = true;
    menuBtn.setAttribute("aria-expanded", "false");
  });

  $("action-import-csv").addEventListener("click", () => {
    pendingImportRows = [];
    $("import-file").value = "";
    $("import-summary").textContent = "";
    $("import-submit").disabled = true;
    $("import-dialog").showModal();
  });
  $("action-export-csv").addEventListener("click", () => {
    $("export-combine").checked = false;
    $("export-dialog").showModal();
  });

  // Person dialog
  $("person-close").addEventListener("click", () => $("person-dialog").close());
  $("pf-cancel").addEventListener("click", () => $("person-dialog").close());
  $("person-form").addEventListener("submit", async (ev) => {
    ev.preventDefault();
    const name = $("pf-name").value.trim();
    if (!name) return;
    const aliases = $("pf-aliases")
      .value.split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    const body = {
      name,
      aliases,
      favorite: $("pf-favorite").checked,
      email: $("pf-email").value.trim() || null,
      phone: $("pf-phone").value.trim() || null,
      birthday: $("pf-birthday").value.trim() || null,
      notes: $("pf-notes").value.trim() || null,
      account: $("pf-account").value || null,
    };
    try {
      // If linking an account, unlink it from any other contact first (one contact per account).
      if (body.account) {
        const prev = contacts.find(
          (c) => c.account === body.account && c.path !== editingContactPath,
        );
        if (prev) {
          await hs.records.update(prev.path, { account: null });
        }
      }
      if (editingContactPath) {
        await hs.records.update(editingContactPath, body);
        toast("Person updated");
      } else {
        const clean = {};
        for (const [k, v] of Object.entries(body)) {
          if (v !== null) clean[k] = v;
        }
        await hs.records.create("contacts", clean);
        toast("Person added");
      }
      $("person-dialog").close();
      await refresh();
    } catch (err) {
      $("pf-error").textContent = err.message;
    }
  });

  // Detail dialog
  $("detail-close").addEventListener("click", () => $("detail-dialog").close());
  $("detail-edit-btn").addEventListener("click", () => {
    if (!viewingContactPath) return;
    openPersonDialog(viewingContactPath);
  });
  $("detail-fav-btn").addEventListener("click", async () => {
    const c = contactByPath(viewingContactPath);
    if (!c) return;
    try {
      await hs.records.update(c.path, { favorite: !c.favorite });
      await refresh();
    } catch (err) {
      showError(err.message);
    }
  });
  $("detail-delete-btn").addEventListener("click", async () => {
    const c = contactByPath(viewingContactPath);
    if (!c) return;
    try {
      // Cascade-clean relationships and household memberships.
      const toDelete = relationships.filter(
        (r) => r.person_a === c.path || r.person_b === c.path,
      );
      for (const r of toDelete) {
        await hs.records.delete(r.path);
      }
      for (const h of householdsForContact(c.path)) {
        const nextMembers = (h.members || []).filter((m) => m !== c.path);
        await hs.records.update(h.path, { members: nextMembers });
      }
      await hs.records.delete(c.path);
      $("detail-dialog").close();
      toast(`Deleted ${c.name}`);
      await refresh();
    } catch (err) {
      showError(err.message);
    }
  });

  $("add-rel-form").addEventListener("submit", async (ev) => {
    ev.preventDefault();
    const other = $("rel-other").value;
    const choice = $("rel-kind").value;
    if (!viewingContactPath || !other || other === viewingContactPath) return;
    const payload =
      choice === "child"
        ? { person_a: other, person_b: viewingContactPath, kind: "parent" }
        : { person_a: viewingContactPath, person_b: other, kind: choice };
    try {
      await hs.records.create("person_relationships", payload);
      await refresh();
      toast("Relationship added");
    } catch (err) {
      showError(err.message);
    }
  });

  // Household dialog
  $("household-close").addEventListener("click", () => $("household-dialog").close());
  $("hf-cancel").addEventListener("click", () => $("household-dialog").close());
  $("household-form").addEventListener("submit", async (ev) => {
    ev.preventDefault();
    const name = $("hf-name").value.trim();
    if (!name) return;
    const members = [...$("hf-members").querySelectorAll("input:checked")].map(
      (el) => el.value,
    );
    const body = {
      name,
      members,
      line1: $("hf-line1").value.trim() || null,
      line2: $("hf-line2").value.trim() || null,
      city: $("hf-city").value.trim() || null,
      state: $("hf-state").value.trim() || null,
      postal_code: $("hf-postal").value.trim() || null,
      country: $("hf-country").value.trim() || null,
      wifi_network: $("hf-wifi").value.trim() || null,
    };
    try {
      if (editingHouseholdPath) {
        await hs.records.update(editingHouseholdPath, body);
        toast("Household updated");
      } else {
        const clean = {};
        for (const [k, v] of Object.entries(body)) {
          if (v !== null) clean[k] = v;
        }
        await hs.records.create("households", clean);
        toast("Household added");
      }
      $("household-dialog").close();
      await refresh();
    } catch (err) {
      $("hf-error").textContent = err.message;
    }
  });
  $("hf-delete").addEventListener("click", async () => {
    if (!editingHouseholdPath) return;
    try {
      await hs.records.delete(editingHouseholdPath);
      $("household-dialog").close();
      toast("Household deleted");
      await refresh();
    } catch (err) {
      $("hf-error").textContent = err.message;
    }
  });

  // Import/export dialogs
  $("import-close").addEventListener("click", () => $("import-dialog").close());
  $("import-cancel").addEventListener("click", () => $("import-dialog").close());
  $("download-template-btn").addEventListener("click", () => {
    downloadCsv(
      "people-template.csv",
      ["name", "aliases", "email", "phone", "birthday", "partner", "household", "line1", "city", "state", "postal_code", "notes"],
      [
        {
          name: "Sam Rivera",
          aliases: "Sammy",
          email: "sam@example.com",
          phone: "555-0100",
          birthday: "1988-04-12",
          partner: "Alex Rivera",
          household: "Rivera Home",
          line1: "123 Maple St",
          city: "Portland",
          state: "OR",
          postal_code: "97205",
          notes: "",
        },
      ],
    );
  });
  $("import-file").addEventListener("change", async (ev) => {
    const file = ev.target.files?.[0];
    if (!file) return;
    const text = await file.text();
    pendingImportRows = parseCsv(text).filter((r) => r.name);
    $("import-summary").textContent =
      pendingImportRows.length > 0
        ? `Ready to import ${pendingImportRows.length} ${pendingImportRows.length === 1 ? "person" : "people"}.`
        : "No valid rows found (make sure there is a 'name' column).";
    $("import-submit").disabled = pendingImportRows.length === 0;
  });
  $("import-submit").addEventListener("click", async () => {
    if (pendingImportRows.length === 0) return;
    $("import-submit").disabled = true;
    try {
      await runCsvImport(pendingImportRows);
      $("import-dialog").close();
    } catch (err) {
      $("import-summary").textContent = err.message;
    } finally {
      $("import-submit").disabled = false;
    }
  });

  $("export-close").addEventListener("click", () => $("export-dialog").close());
  $("export-cancel").addEventListener("click", () => $("export-dialog").close());
  $("export-download").addEventListener("click", () => {
    exportPeopleCsv($("export-combine").checked);
    $("export-dialog").close();
  });
}

async function init() {
  wireEvents();
  try {
    hs = await connect();
    await refresh();
    hs.records.watch("*", () => {
      refresh().catch(() => {});
    });
  } catch (err) {
    showError(err.message || "Could not connect to Homestead");
    $("live-status").textContent = "Offline";
  }
}

init();

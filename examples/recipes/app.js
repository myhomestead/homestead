import { connect } from "/_homestead/sdk.js";

const $ = (id) => document.getElementById(id);

const UNITS = new Set([
  "cup", "cups", "tbsp", "tablespoon", "tablespoons", "tsp", "teaspoon", "teaspoons",
  "oz", "ounce", "ounces", "lb", "lbs", "pound", "pounds", "g", "gram", "grams",
  "kg", "ml", "l", "liter", "liters", "clove", "cloves", "can", "cans",
  "slice", "slices", "piece", "pieces", "pinch", "dash", "bunch", "stalk", "stalks",
  "sprig", "sprigs", "package", "pkg", "stick", "sticks", "head", "jar", "bottle",
]);

const UNICODE_FRACTIONS = {
  "¼": 0.25, "½": 0.5, "¾": 0.75,
  "⅓": 1 / 3, "⅔": 2 / 3,
  "⅛": 0.125, "⅜": 0.375, "⅝": 0.625, "⅞": 0.875,
};

let hs = null;
let recipes = [];
let cookbooks = [];
let logs = [];
let aiCaps = { available: false, tiers: {} };

let activeTab = "recipes";
let activeTag = "";
let activeCookbookPath = "";
let searchQuery = "";
let viewingRecipePath = null;
let editingRecipePath = null;
let editingCookbookPath = null;
let currentScale = 1;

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

function recipeByPath(path) {
  return recipes.find((r) => r.path === path) || null;
}

function logsForRecipe(recipePath) {
  return logs
    .filter((l) => l.recipe === recipePath)
    .sort((a, b) => String(b.date || "").localeCompare(String(a.date || "")));
}

function averageRating(recipePath) {
  const rated = logsForRecipe(recipePath).filter(
    (l) => typeof l.rating === "number" && l.rating > 0,
  );
  if (rated.length === 0) return null;
  const sum = rated.reduce((acc, l) => acc + l.rating, 0);
  return (sum / rated.length).toFixed(1);
}

function parseNumberToken(tok) {
  if (!tok) return null;
  if (UNICODE_FRACTIONS[tok] !== undefined) return UNICODE_FRACTIONS[tok];
  const fracMatch = /^(\d+)\/(\d+)$/.exec(tok);
  if (fracMatch) {
    const den = Number(fracMatch[2]);
    return den > 0 ? Number(fracMatch[1]) / den : null;
  }
  const num = Number(tok);
  return Number.isFinite(num) && num > 0 ? num : null;
}

function parseIngredientLine(line, group) {
  const raw = line.trim().replace(/^[-*•]\s*/, "");
  if (!raw) return null;

  // Replace glued unicode fractions like "1½" -> "1 ½".
  const normalized = raw.replace(/(\d)([¼½¾⅓⅔⅛⅜⅝⅞])/g, "$1 $2");
  const tokens = normalized.split(/\s+/);
  let idx = 0;
  let qty = null;

  const first = parseNumberToken(tokens[0]);
  if (first !== null) {
    qty = first;
    idx = 1;
    const second = parseNumberToken(tokens[1]);
    if (second !== null && second < 1) {
      qty += second;
      idx = 2;
    }
  }

  let unit = "";
  if (idx < tokens.length) {
    const candidate = tokens[idx].toLowerCase().replace(/[.,]$/, "");
    if (qty !== null && UNITS.has(candidate)) {
      unit = tokens[idx].replace(/[.,]$/, "");
      idx++;
    }
  }

  const rest = tokens.slice(idx).join(" ").trim();
  let item = rest || raw;
  let notes = "";
  const commaIdx = rest.indexOf(",");
  if (commaIdx > 0) {
    item = rest.slice(0, commaIdx).trim();
    notes = rest.slice(commaIdx + 1).trim();
  }

  const out = { item, raw };
  if (qty !== null) out.qty = Math.round(qty * 1000) / 1000;
  if (unit) out.unit = unit;
  if (notes) out.notes = notes;
  if (group) out.group = group;
  return out;
}

function parseIngredientsBlock(text) {
  const out = [];
  let currentGroup = "";
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    if (line.endsWith(":") && line.length < 60) {
      currentGroup = line.slice(0, -1).trim();
      continue;
    }
    const parsed = parseIngredientLine(line, currentGroup);
    if (parsed) out.push(parsed);
  }
  return out;
}

function formatIngredientsBlock(list) {
  if (!Array.isArray(list) || list.length === 0) return "";
  const lines = [];
  let lastGroup = "";
  for (const ing of list) {
    const g = ing.group || "";
    if (g && g !== lastGroup) {
      if (lines.length > 0) lines.push("");
      lines.push(`${g}:`);
      lastGroup = g;
    }
    if (ing.raw) {
      lines.push(ing.raw);
    } else {
      const parts = [
        ing.qty !== undefined ? formatScaledQty(ing.qty) : "",
        ing.unit || "",
        ing.item || "",
        ing.notes ? `, ${ing.notes}` : "",
      ].filter(Boolean);
      lines.push(parts.join(" ").replace(" ,", ","));
    }
  }
  return lines.join("\n");
}

function formatScaledQty(value) {
  if (typeof value !== "number" || !Number.isFinite(value)) return "";
  const whole = Math.floor(value);
  const frac = value - whole;
  const nice = [
    [0, ""],
    [1 / 8, "⅛"],
    [1 / 4, "¼"],
    [1 / 3, "⅓"],
    [3 / 8, "⅜"],
    [1 / 2, "½"],
    [5 / 8, "⅝"],
    [2 / 3, "⅔"],
    [3 / 4, "¾"],
    [7 / 8, "⅞"],
    [1, "1"],
  ];
  let best = null;
  for (const [target, sym] of nice) {
    if (Math.abs(frac - target) <= 0.04) {
      best = sym;
      break;
    }
  }
  if (best === "1") return String(whole + 1);
  if (best !== null) {
    if (whole === 0) return best || "0";
    return best ? `${whole} ${best}` : String(whole);
  }
  return String(Math.round(value * 100) / 100);
}

function formatIngredientDisplay(ing, scale) {
  if (typeof ing.qty === "number" && Number.isFinite(ing.qty)) {
    const scaled = formatScaledQty(ing.qty * scale);
    const base = [scaled, ing.unit || "", ing.item || ""].filter(Boolean).join(" ");
    return ing.notes ? `${base}, ${ing.notes}` : base;
  }
  return ing.raw || ing.item || "";
}

function parsePlainTextRecipe(text) {
  const lines = text.split(/\r?\n/).map((l) => l.trim());
  const nonEmpty = lines.filter(Boolean);
  const title = nonEmpty[0] || "Imported Recipe";

  let mode = "header";
  const ingLines = [];
  const stepLines = [];
  const noteLines = [];

  for (let i = 1; i < lines.length; i++) {
    const line = lines[i];
    if (!line) continue;
    const lower = line.toLowerCase();
    if (/^(ingredients|what you need):?$/.test(lower)) {
      mode = "ingredients";
      continue;
    }
    if (/^(instructions|directions|method|steps|preparation):?$/.test(lower)) {
      mode = "steps";
      continue;
    }
    if (/^(notes|tips):?$/.test(lower)) {
      mode = "notes";
      continue;
    }
    if (mode === "header") {
      if (/^\d+[.)]\s+/.test(line)) {
        mode = "steps";
        stepLines.push(line.replace(/^\d+[.)]\s+/, ""));
      } else {
        mode = "ingredients";
        ingLines.push(line);
      }
    } else if (mode === "ingredients") {
      if (/^\d+[.)]\s+/.test(line)) {
        mode = "steps";
        stepLines.push(line.replace(/^\d+[.)]\s+/, ""));
      } else {
        ingLines.push(line);
      }
    } else if (mode === "steps") {
      stepLines.push(line.replace(/^\d+[.)]\s+/, ""));
    } else {
      noteLines.push(line);
    }
  }

  return {
    title,
    parsed_ingredients: parseIngredientsBlock(ingLines.join("\n")),
    steps: stepLines,
    method: noteLines.join("\n"),
    tags: [],
    prep_time: "",
    cook_time: "",
    servings: "",
    source_pointer: "",
  };
}

function renderTagFilters() {
  const container = $("tag-filters");
  container.innerHTML = "";
  const tagSet = new Set();
  for (const r of recipes) {
    for (const t of r.tags || []) {
      if (t) tagSet.add(t);
    }
  }
  const tags = [...tagSet].sort();
  if (tags.length === 0) return;

  for (const tag of tags) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = `tag-chip${activeTag === tag ? " active" : ""}`;
    btn.textContent = `#${tag}`;
    btn.addEventListener("click", () => {
      activeTag = activeTag === tag ? "" : tag;
      render();
    });
    container.appendChild(btn);
  }
}

function render() {
  $("recipes-view").hidden = activeTab !== "recipes";
  $("cookbooks-view").hidden = activeTab !== "cookbooks";
  $("tab-recipes").classList.toggle("active", activeTab === "recipes");
  $("tab-recipes").setAttribute("aria-pressed", String(activeTab === "recipes"));
  $("tab-cookbooks").classList.toggle("active", activeTab === "cookbooks");
  $("tab-cookbooks").setAttribute("aria-pressed", String(activeTab === "cookbooks"));
  $("add-primary-btn").textContent =
    activeTab === "recipes" ? "+ New recipe" : "+ New cookbook";

  const activeCb = activeCookbookPath
    ? cookbooks.find((c) => c.path === activeCookbookPath)
    : null;
  $("active-cookbook-banner").hidden = !activeCb || activeTab !== "recipes";
  $("clear-cookbook-filter").hidden = !activeCb || activeTab !== "recipes";
  if (activeCb) {
    $("active-cookbook-banner").textContent = `Cookbook: ${activeCb.name}`;
  }

  renderTagFilters();

  if (activeTab === "recipes") {
    renderRecipes(activeCb);
  } else {
    renderCookbooks();
  }

  if ($("recipe-detail-dialog").open && viewingRecipePath) {
    const cur = recipeByPath(viewingRecipePath);
    if (cur) {
      renderRecipeDetail(cur);
    } else {
      $("recipe-detail-dialog").close();
    }
  }
}

function renderRecipes(activeCb) {
  const grid = $("recipes-grid");
  grid.innerHTML = "";
  const q = searchQuery.trim().toLowerCase();
  const cbSet = activeCb ? new Set(activeCb.recipes || []) : null;

  const filtered = recipes
    .filter((r) => (!cbSet || cbSet.has(r.path)))
    .filter((r) => (!activeTag || (r.tags || []).includes(activeTag)))
    .filter((r) => {
      if (!q) return true;
      const ingText = (r.parsed_ingredients || [])
        .map((i) => `${i.item || ""} ${i.raw || ""}`)
        .join(" ");
      const blob = [r.title, r.source_pointer, ...(r.tags || []), ingText]
        .filter(Boolean)
        .join(" ")
        .toLowerCase();
      return blob.includes(q);
    })
    .sort((a, b) => (a.title || "").localeCompare(b.title || ""));

  $("count-pill").hidden = false;
  $("count-pill").textContent = `${filtered.length} ${filtered.length === 1 ? "recipe" : "recipes"}`;
  $("recipes-empty").hidden = filtered.length > 0;

  for (const r of filtered) {
    const card = document.createElement("article");
    card.className = "hs-card recipe-card";
    card.tabIndex = 0;

    if (r.image) {
      const img = document.createElement("img");
      img.className = "card-photo";
      img.src = hs.blobs.url(r.image);
      img.alt = r.title;
      card.appendChild(img);
    }

    const title = document.createElement("h2");
    title.className = "card-title";
    title.textContent = r.title;
    card.appendChild(title);

    const timing = [
      r.prep_time ? `Prep ${r.prep_time}` : "",
      r.cook_time ? `Cook ${r.cook_time}` : "",
      r.servings || "",
    ]
      .filter(Boolean)
      .join(" · ");
    if (timing) {
      const p = document.createElement("p");
      p.className = "meta-line";
      p.textContent = timing;
      card.appendChild(p);
    }

    const avg = averageRating(r.path);
    const pills = document.createElement("div");
    pills.className = "pill-row";
    if (avg) {
      const pill = document.createElement("span");
      pill.className = "hs-pill";
      pill.textContent = `★ ${avg}`;
      pills.appendChild(pill);
    }
    for (const tag of (r.tags || []).slice(0, 4)) {
      const pill = document.createElement("span");
      pill.className = "hs-pill";
      pill.textContent = `#${tag}`;
      pills.appendChild(pill);
    }
    if (pills.childElementCount > 0) {
      card.appendChild(pills);
    }

    card.addEventListener("click", () => openRecipeDetail(r.path));
    card.addEventListener("keydown", (ev) => {
      if (ev.key === "Enter" || ev.key === " ") {
        ev.preventDefault();
        openRecipeDetail(r.path);
      }
    });
    grid.appendChild(card);
  }
}

function renderCookbooks() {
  const grid = $("cookbooks-grid");
  grid.innerHTML = "";
  const q = searchQuery.trim().toLowerCase();

  const filtered = cookbooks
    .filter((c) => {
      if (!q) return true;
      return `${c.name || ""} ${c.description || ""}`.toLowerCase().includes(q);
    })
    .sort((a, b) => (a.name || "").localeCompare(b.name || ""));

  $("count-pill").hidden = false;
  $("count-pill").textContent = `${filtered.length} ${filtered.length === 1 ? "cookbook" : "cookbooks"}`;
  $("cookbooks-empty").hidden = filtered.length > 0;

  for (const cb of filtered) {
    const card = document.createElement("article");
    card.className = "hs-card cookbook-card";

    const head = document.createElement("div");
    head.className = "hs-row header-row";
    const title = document.createElement("h2");
    title.className = "card-title";
    title.textContent = cb.name;
    const editBtn = document.createElement("button");
    editBtn.type = "button";
    editBtn.className = "hs-btn small-btn";
    editBtn.textContent = "Edit";
    editBtn.addEventListener("click", (ev) => {
      ev.stopPropagation();
      openCookbookDialog(cb.path);
    });
    head.append(title, editBtn);
    card.appendChild(head);

    if (cb.description) {
      const p = document.createElement("p");
      p.className = "meta-line";
      p.textContent = cb.description;
      card.appendChild(p);
    }

    const count = (cb.recipes || []).filter((p) => recipeByPath(p)).length;
    const pill = document.createElement("span");
    pill.className = "hs-pill";
    pill.textContent = `${count} ${count === 1 ? "recipe" : "recipes"}`;
    card.appendChild(pill);

    card.addEventListener("click", () => {
      activeCookbookPath = cb.path;
      activeTab = "recipes";
      render();
    });
    grid.appendChild(card);
  }
}

function openRecipeDetail(path) {
  const r = recipeByPath(path);
  if (!r) return;
  viewingRecipePath = path;
  currentScale = 1;
  $("log-form").hidden = true;
  renderRecipeDetail(r);
  $("recipe-detail-dialog").showModal();
}

function renderRecipeDetail(r) {
  $("rd-title").textContent = r.title;

  const img = $("rd-image");
  if (r.image) {
    img.src = hs.blobs.url(r.image);
    img.hidden = false;
  } else {
    img.hidden = true;
  }

  const meta = $("rd-meta");
  meta.innerHTML = "";
  const badges = [
    r.prep_time ? `Prep: ${r.prep_time}` : "",
    r.cook_time ? `Cook: ${r.cook_time}` : "",
    r.servings ? `Yield: ${r.servings}` : "",
    ...(r.tags || []).map((t) => `#${t}`),
  ].filter(Boolean);
  for (const text of badges) {
    const pill = document.createElement("span");
    pill.className = "hs-pill";
    pill.textContent = text;
    meta.appendChild(pill);
  }

  if (r.source_pointer) {
    $("rd-source").textContent = `Source: ${r.source_pointer}`;
    $("rd-source").hidden = false;
  } else {
    $("rd-source").hidden = true;
  }

  for (const btn of document.querySelectorAll(".scale-btn")) {
    btn.classList.toggle("active", Number(btn.dataset.scale) === currentScale);
  }

  const ingWrap = $("rd-ingredients");
  ingWrap.innerHTML = "";
  let lastGroup = "";
  for (const ing of r.parsed_ingredients || []) {
    if (ing.group && ing.group !== lastGroup) {
      const h = document.createElement("div");
      h.className = "ingredient-group-heading";
      h.textContent = ing.group;
      ingWrap.appendChild(h);
      lastGroup = ing.group;
    }
    const label = document.createElement("label");
    label.className = "ingredient-item";
    const cb = document.createElement("input");
    cb.type = "checkbox";
    cb.addEventListener("change", () => label.classList.toggle("checked", cb.checked));
    const span = document.createElement("span");
    span.textContent = formatIngredientDisplay(ing, currentScale);
    label.append(cb, span);
    ingWrap.appendChild(label);
  }

  const stepsList = $("rd-steps");
  stepsList.innerHTML = "";
  const steps = r.steps || [];
  $("rd-steps-empty").hidden = steps.length > 0;
  for (const step of steps) {
    const li = document.createElement("li");
    li.className = "step-item";
    li.textContent = step;
    li.addEventListener("click", () => li.classList.toggle("done"));
    stepsList.appendChild(li);
  }

  if (r.method) {
    $("rd-method").textContent = r.method;
    $("rd-method-wrap").hidden = false;
  } else {
    $("rd-method-wrap").hidden = true;
  }

  // Cookbook membership toggles
  const cbWrap = $("rd-cookbooks");
  cbWrap.innerHTML = "";
  if (cookbooks.length === 0) {
    const span = document.createElement("span");
    span.className = "hs-muted";
    span.textContent = "Create a cookbook in the Cookbooks tab to organize recipes.";
    cbWrap.appendChild(span);
  } else {
    for (const cb of cookbooks) {
      const inCb = Array.isArray(cb.recipes) && cb.recipes.includes(r.path);
      const chip = document.createElement("button");
      chip.type = "button";
      chip.className = `tag-chip${inCb ? " active" : ""}`;
      chip.textContent = `${inCb ? "✓ " : "+ "}${cb.name}`;
      chip.addEventListener("click", async () => {
        const current = Array.isArray(cb.recipes) ? cb.recipes : [];
        const next = inCb
          ? current.filter((p) => p !== r.path)
          : [...current, r.path];
        try {
          await hs.records.update(cb.path, { recipes: next });
          await refresh();
        } catch (err) {
          showError(err.message);
        }
      });
      cbWrap.appendChild(chip);
    }
  }

  // Cooking logs
  const logList = $("rd-logs");
  logList.innerHTML = "";
  const rLogs = logsForRecipe(r.path);
  $("rd-logs-empty").hidden = rLogs.length > 0;
  for (const l of rLogs) {
    const li = document.createElement("li");
    li.className = "hs-stack";
    const top = document.createElement("div");
    top.className = "hs-row header-row";
    const dateStr = l.date ? new Date(l.date).toLocaleDateString() : "";
    const summary = [
      dateStr,
      l.rating ? `${"★".repeat(Math.round(l.rating))}` : "",
      l.success === false ? "Needs work" : "",
    ]
      .filter(Boolean)
      .join(" · ");
    const strong = document.createElement("strong");
    strong.textContent = summary || "Cooked";
    const del = document.createElement("button");
    del.type = "button";
    del.className = "hs-btn small-btn";
    del.textContent = "Delete";
    del.addEventListener("click", async () => {
      try {
        await hs.records.delete(l.path);
        await refresh();
      } catch (err) {
        showError(err.message);
      }
    });
    top.append(strong, del);
    li.appendChild(top);
    if (l.notes) {
      const p = document.createElement("p");
      p.className = "meta-line";
      p.textContent = l.notes;
      li.appendChild(p);
    }
    if (l.deviated && l.deviation_notes) {
      const p = document.createElement("p");
      p.className = "meta-line";
      p.textContent = `Changes: ${l.deviation_notes}`;
      li.appendChild(p);
    }
    logList.appendChild(li);
  }
}

function openRecipeForm(prefill = null, path = null) {
  editingRecipePath = path;
  $("rf-heading").textContent = path ? "Edit Recipe" : "New Recipe";
  $("rf-title").value = prefill?.title || "";
  $("rf-prep").value = prefill?.prep_time || "";
  $("rf-cook").value = prefill?.cook_time || "";
  $("rf-servings").value = prefill?.servings || "";
  $("rf-tags").value = Array.isArray(prefill?.tags) ? prefill.tags.join(", ") : "";
  $("rf-source").value = prefill?.source_pointer || "";
  $("rf-ingredients").value = formatIngredientsBlock(prefill?.parsed_ingredients || []);
  $("rf-steps").value = Array.isArray(prefill?.steps) ? prefill.steps.join("\n") : "";
  $("rf-method").value = prefill?.method || "";
  $("rf-image-file").value = "";
  $("rf-error").textContent = "";
  $("recipe-form-dialog").showModal();
  $("rf-title").focus();
}

function openCookbookDialog(path = null) {
  editingCookbookPath = path;
  const existing = path ? cookbooks.find((c) => c.path === path) : null;
  $("cb-heading").textContent = existing ? "Edit Cookbook" : "New Cookbook";
  $("cb-name").value = existing?.name || "";
  $("cb-desc").value = existing?.description || "";
  $("cb-delete").hidden = !existing;
  $("cb-error").textContent = "";

  const selected = new Set(existing?.recipes || []);
  const picker = $("cb-recipes");
  picker.innerHTML = "";
  const sorted = [...recipes].sort((a, b) => (a.title || "").localeCompare(b.title || ""));
  if (sorted.length === 0) {
    const span = document.createElement("span");
    span.className = "hs-muted";
    span.textContent = "Add recipes first to include them in this cookbook.";
    picker.appendChild(span);
  } else {
    for (const r of sorted) {
      const label = document.createElement("label");
      label.className = "member-chip";
      const cb = document.createElement("input");
      cb.type = "checkbox";
      cb.value = r.path;
      cb.checked = selected.has(r.path);
      label.append(cb, document.createTextNode(r.title));
      picker.appendChild(label);
    }
  }
  $("cookbook-dialog").showModal();
  $("cb-name").focus();
}

async function refresh() {
  const [rList, cList, lList] = await Promise.all([
    hs.records.listAll("recipes"),
    hs.records.listAll("cookbooks"),
    hs.records.listAll("recipe_logs"),
  ]);
  recipes = rList;
  cookbooks = cList;
  logs = lList;
  render();
}

function wireEvents() {
  $("tab-recipes").addEventListener("click", () => {
    activeTab = "recipes";
    render();
  });
  $("tab-cookbooks").addEventListener("click", () => {
    activeTab = "cookbooks";
    render();
  });
  $("clear-cookbook-filter").addEventListener("click", () => {
    activeCookbookPath = "";
    render();
  });
  $("search-input").addEventListener("input", (ev) => {
    searchQuery = ev.target.value;
    render();
  });
  $("add-primary-btn").addEventListener("click", () => {
    if (activeTab === "recipes") {
      openRecipeForm(null, null);
    } else {
      openCookbookDialog(null);
    }
  });

  // Detail dialog
  $("rd-close").addEventListener("click", () => $("recipe-detail-dialog").close());
  $("rd-edit").addEventListener("click", () => {
    const cur = recipeByPath(viewingRecipePath);
    if (!cur) return;
    openRecipeForm(cur, cur.path);
  });
  $("rd-delete").addEventListener("click", async () => {
    const cur = recipeByPath(viewingRecipePath);
    if (!cur) return;
    try {
      // Remove from cookbooks and delete associated logs.
      for (const cb of cookbooks) {
        if (Array.isArray(cb.recipes) && cb.recipes.includes(cur.path)) {
          await hs.records.update(cb.path, {
            recipes: cb.recipes.filter((p) => p !== cur.path),
          });
        }
      }
      for (const l of logsForRecipe(cur.path)) {
        await hs.records.delete(l.path);
      }
      await hs.records.delete(cur.path);
      $("recipe-detail-dialog").close();
      toast(`Deleted ${cur.title}`);
      await refresh();
    } catch (err) {
      showError(err.message);
    }
  });

  for (const btn of document.querySelectorAll(".scale-btn")) {
    btn.addEventListener("click", () => {
      currentScale = Number(btn.dataset.scale) || 1;
      const cur = recipeByPath(viewingRecipePath);
      if (cur) renderRecipeDetail(cur);
    });
  }

  $("rd-add-log-btn").addEventListener("click", () => {
    $("log-form").hidden = !$("log-form").hidden;
  });
  $("lf-cancel").addEventListener("click", () => {
    $("log-form").hidden = true;
  });
  $("lf-deviated").addEventListener("change", () => {
    $("lf-dev-wrap").hidden = !$("lf-deviated").checked;
  });
  $("log-form").addEventListener("submit", async (ev) => {
    ev.preventDefault();
    if (!viewingRecipePath) return;
    const body = {
      recipe: viewingRecipePath,
      date: new Date().toISOString(),
      rating: Number($("lf-rating").value),
      success: $("lf-success").checked,
      deviated: $("lf-deviated").checked,
    };
    const notes = $("lf-notes").value.trim();
    const devNotes = $("lf-dev-notes").value.trim();
    if (notes) body.notes = notes;
    if (body.deviated && devNotes) body.deviation_notes = devNotes;
    try {
      await hs.records.create("recipe_logs", body);
      $("lf-notes").value = "";
      $("lf-dev-notes").value = "";
      $("lf-deviated").checked = false;
      $("lf-dev-wrap").hidden = true;
      $("log-form").hidden = true;
      toast("Cooking attempt logged");
      await refresh();
    } catch (err) {
      showError(err.message);
    }
  });

  // Recipe form
  $("rf-close").addEventListener("click", () => $("recipe-form-dialog").close());
  $("rf-cancel").addEventListener("click", () => $("recipe-form-dialog").close());
  $("recipe-form").addEventListener("submit", async (ev) => {
    ev.preventDefault();
    const title = $("rf-title").value.trim();
    const parsed_ingredients = parseIngredientsBlock($("rf-ingredients").value);
    if (!title || parsed_ingredients.length === 0) {
      $("rf-error").textContent = "Title and at least one ingredient are required.";
      return;
    }
    const steps = $("rf-steps")
      .value.split(/\r?\n/)
      .map((s) => s.trim().replace(/^\d+[.)]\s+/, ""))
      .filter(Boolean);
    const tags = $("rf-tags")
      .value.split(",")
      .map((t) => t.trim().toLowerCase())
      .filter(Boolean);

    $("rf-save").disabled = true;
    try {
      let imagePath = editingRecipePath ? recipeByPath(editingRecipePath)?.image || null : null;
      const file = $("rf-image-file").files?.[0];
      if (file) {
        const blob = await hs.blobs.upload(file);
        imagePath = blob.path;
      }

      const body = {
        title,
        parsed_ingredients,
        steps,
        tags,
        prep_time: $("rf-prep").value.trim() || null,
        cook_time: $("rf-cook").value.trim() || null,
        servings: $("rf-servings").value.trim() || null,
        source_pointer: $("rf-source").value.trim() || null,
        method: $("rf-method").value.trim() || null,
        image: imagePath,
      };

      if (editingRecipePath) {
        await hs.records.update(editingRecipePath, body);
        toast("Recipe updated");
      } else {
        const clean = {};
        for (const [k, v] of Object.entries(body)) {
          if (v !== null) clean[k] = v;
        }
        const created = await hs.records.create("recipes", clean);
        viewingRecipePath = created.path;
        toast("Recipe saved");
      }
      $("recipe-form-dialog").close();
      await refresh();
    } catch (err) {
      $("rf-error").textContent = err.message;
    } finally {
      $("rf-save").disabled = false;
    }
  });

  // Cookbook dialog
  $("cb-close").addEventListener("click", () => $("cookbook-dialog").close());
  $("cb-cancel").addEventListener("click", () => $("cookbook-dialog").close());
  $("cookbook-form").addEventListener("submit", async (ev) => {
    ev.preventDefault();
    const name = $("cb-name").value.trim();
    if (!name) return;
    const selectedRecipes = [...$("cb-recipes").querySelectorAll("input:checked")].map(
      (el) => el.value,
    );
    const body = {
      name,
      description: $("cb-desc").value.trim() || null,
      recipes: selectedRecipes,
    };
    try {
      if (editingCookbookPath) {
        await hs.records.update(editingCookbookPath, body);
        toast("Cookbook updated");
      } else {
        const clean = {};
        for (const [k, v] of Object.entries(body)) {
          if (v !== null) clean[k] = v;
        }
        await hs.records.create("cookbooks", clean);
        toast("Cookbook created");
      }
      $("cookbook-dialog").close();
      await refresh();
    } catch (err) {
      $("cb-error").textContent = err.message;
    }
  });
  $("cb-delete").addEventListener("click", async () => {
    if (!editingCookbookPath) return;
    try {
      await hs.records.delete(editingCookbookPath);
      if (activeCookbookPath === editingCookbookPath) activeCookbookPath = "";
      $("cookbook-dialog").close();
      toast("Cookbook deleted");
      await refresh();
    } catch (err) {
      $("cb-error").textContent = err.message;
    }
  });

  // Import dialog
  $("import-btn").addEventListener("click", () => {
    $("imp-text").value = "";
    $("imp-files").value = "";
    $("imp-status").textContent = "";
    $("imp-extract-photo").disabled = true;
    const canAi = Boolean(aiCaps && aiCaps.available);
    const canVision = canAi && (!aiCaps.tiers || aiCaps.tiers.vision !== false);
    $("imp-parse-ai").hidden = !canAi;
    $("imp-photo-hint").textContent = canVision
      ? "Upload 1–3 screenshots or cookbook photos to extract a structured recipe with Homestead Vision AI."
      : "Vision AI is currently off in Homestead settings. Enable a vision-capable model to import from photos.";
    $("import-dialog").showModal();
  });
  $("imp-close").addEventListener("click", () => $("import-dialog").close());
  $("imp-tab-text").addEventListener("click", () => {
    $("imp-tab-text").classList.add("active");
    $("imp-tab-photo").classList.remove("active");
    $("imp-text-panel").hidden = false;
    $("imp-photo-panel").hidden = true;
  });
  $("imp-tab-photo").addEventListener("click", () => {
    $("imp-tab-photo").classList.add("active");
    $("imp-tab-text").classList.remove("active");
    $("imp-photo-panel").hidden = false;
    $("imp-text-panel").hidden = true;
  });
  $("imp-parse-local").addEventListener("click", () => {
    const text = $("imp-text").value.trim();
    if (!text) return;
    const draft = parsePlainTextRecipe(text);
    $("import-dialog").close();
    openRecipeForm(draft, null);
  });
  $("imp-parse-ai").addEventListener("click", async () => {
    const text = $("imp-text").value.trim();
    if (!text) return;
    $("imp-status").textContent = "Parsing recipe with AI…";
    $("imp-parse-ai").disabled = true;
    try {
      const res = await hs.handlers.run("extract", { text });
      const out = res?.result || res;
      if (out?.recipe) {
        $("import-dialog").close();
        openRecipeForm(out.recipe, null);
      } else {
        $("imp-status").textContent = out?.error || "AI unavailable; use 'Parse into editor' instead.";
      }
    } catch (err) {
      $("imp-status").textContent = err.message;
    } finally {
      $("imp-parse-ai").disabled = false;
    }
  });
  $("imp-files").addEventListener("change", () => {
    const canVision = Boolean(aiCaps && aiCaps.available && (!aiCaps.tiers || aiCaps.tiers.vision !== false));
    $("imp-extract-photo").disabled = !canVision || !$("imp-files").files?.length;
  });
  $("imp-extract-photo").addEventListener("click", async () => {
    const files = [...($("imp-files").files || [])].slice(0, 3);
    if (files.length === 0) return;
    $("imp-extract-photo").disabled = true;
    $("imp-status").textContent = "Uploading photo(s) and extracting recipe…";
    try {
      const blobs = [];
      for (const f of files) {
        const uploaded = await hs.blobs.upload(f);
        blobs.push(uploaded.path);
      }
      const res = await hs.handlers.run("extract", { blobs });
      const out = res?.result || res;
      if (out?.recipe) {
        $("import-dialog").close();
        openRecipeForm(out.recipe, null);
      } else {
        $("imp-status").textContent = out?.error || "Could not extract recipe from photo.";
      }
    } catch (err) {
      $("imp-status").textContent = err.message;
    } finally {
      $("imp-extract-photo").disabled = false;
    }
  });
}

async function init() {
  wireEvents();
  try {
    hs = await connect();
    aiCaps = await hs.ai.capabilities().catch(() => ({ available: false, tiers: {} }));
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

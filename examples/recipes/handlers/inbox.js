// Accepts pasted recipes, recipe URLs, or cookbook photos dropped into the
// Universal Household Inbox and saves them as a `recipes` record. Uses
// Homestead AI for structured extraction when available, with a clean fallback.

function fallbackTitle(text, fileName) {
  if (text) {
    const first = text
      .split("\n")
      .map((l) => l.trim())
      .find(Boolean);
    if (first) return first.slice(0, 80);
  }
  if (fileName) return fileName.replace(/\.[^.]+$/, "").replace(/[_-]+/g, " ").trim();
  return "Saved Recipe";
}

function run(event) {
  const input = (event && event.input) || {};
  const text = typeof input.text === "string" ? input.text.trim() : "";
  const blob = typeof input.blob === "string" && input.blob.startsWith("blobs/") ? input.blob : null;
  const fileName = typeof input.file_name === "string" ? input.file_name.trim() : "";
  if (!text && !blob) return { skipped: "empty" };

  let recipe = null;
  const caps = homestead.ai && homestead.ai.capabilities ? homestead.ai.capabilities() : null;
  const canVision = Boolean(caps && caps.available && (!caps.tiers || caps.tiers.vision !== false));
  const canText = Boolean(caps && caps.available);
  if ((blob && canVision) || (!blob && text && canText)) {
    try {
      const res = homestead.ai.extract({
        tier: blob ? "vision" : "fast",
        blobs: blob ? [blob] : undefined,
        text: text || undefined,
        system: "Extract a culinary recipe with title, parsed_ingredients, and steps.",
        prompt: "Parse this recipe into structured JSON.",
        schema: {
          type: "object",
          required: ["title", "parsed_ingredients"],
          properties: {
            title: { type: "string" },
            servings: { type: "string" },
            prep_time: { type: "string" },
            cook_time: { type: "string" },
            steps: { type: "array", items: { type: "string" } },
            parsed_ingredients: {
              type: "array",
              items: {
                type: "object",
                properties: {
                  item: { type: "string" },
                  qty: { type: "number" },
                  unit: { type: "string" },
                  raw: { type: "string" },
                },
              },
            },
          },
        },
        max_tokens: 1500,
      });
      if (res && res.data && typeof res.data.title === "string" && res.data.title.trim()) {
        recipe = {
          title: res.data.title.trim(),
          parsed_ingredients: Array.isArray(res.data.parsed_ingredients)
            ? res.data.parsed_ingredients
            : [],
          steps: Array.isArray(res.data.steps) ? res.data.steps : [],
        };
        if (res.data.servings) recipe.servings = String(res.data.servings);
        if (res.data.prep_time) recipe.prep_time = String(res.data.prep_time);
        if (res.data.cook_time) recipe.cook_time = String(res.data.cook_time);
      }
    } catch (_e) {
      // Fall back cleanly below.
    }
  }

  if (!recipe) {
    const lines = text
      .split("\n")
      .map((l) => l.trim())
      .filter(Boolean);
    recipe = {
      title: fallbackTitle(text, fileName),
      parsed_ingredients: lines.slice(1, 20).map((raw) => ({ item: raw, raw })),
      method: text || undefined,
    };
  }
  if (blob) recipe.image = blob;
  const created = homestead.records.create("recipes", recipe);
  homestead.log(`Saved inbox recipe "${recipe.title}" -> ${created.path}`);
  return created;
}

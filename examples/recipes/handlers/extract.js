// Extracts a structured recipe from pasted text (fast tier) or uploaded
// recipe screenshots / cookbook photos (vision tier) via Homestead AI.
// Degrades gracefully when AI is unavailable.

const RECIPE_SCHEMA = {
  type: "object",
  required: ["title", "parsed_ingredients", "steps"],
  properties: {
    title: { type: "string" },
    source_pointer: { type: "string" },
    prep_time: { type: "string" },
    cook_time: { type: "string" },
    servings: { type: "string" },
    tags: { type: "array", items: { type: "string" } },
    method: { type: "string" },
    steps: { type: "array", items: { type: "string" } },
    parsed_ingredients: {
      type: "array",
      items: {
        type: "object",
        properties: {
          item: { type: "string" },
          qty: { type: "number" },
          unit: { type: "string" },
          notes: { type: "string" },
          raw: { type: "string" },
          group: { type: "string" },
        },
      },
    },
  },
};

function sanitizeIngredient(ing) {
  if (!ing || typeof ing !== "object") return null;
  const out = {};
  if (typeof ing.item === "string" && ing.item.trim()) out.item = ing.item.trim();
  if (typeof ing.qty === "number" && Number.isFinite(ing.qty) && ing.qty > 0) {
    out.qty = ing.qty;
  }
  if (typeof ing.unit === "string" && ing.unit.trim()) out.unit = ing.unit.trim();
  if (typeof ing.notes === "string" && ing.notes.trim()) out.notes = ing.notes.trim();
  if (typeof ing.raw === "string" && ing.raw.trim()) out.raw = ing.raw.trim();
  if (typeof ing.group === "string" && ing.group.trim()) out.group = ing.group.trim();
  if (!out.item && !out.raw) return null;
  if (!out.item) out.item = out.raw;
  if (!out.raw) {
    out.raw = [out.qty, out.unit, out.item, out.notes ? `(${out.notes})` : ""]
      .filter(Boolean)
      .join(" ");
  }
  return out;
}

function run(event) {
  const input = (event && event.input) || {};
  const blobs = Array.isArray(input.blobs)
    ? input.blobs.filter((b) => typeof b === "string" && b.startsWith("blobs/"))
    : [];
  const text = typeof input.text === "string" ? input.text.trim() : "";

  if (blobs.length === 0 && !text) {
    return { error: "Provide pasted recipe text or at least one image blob." };
  }

  const caps = homestead.ai.capabilities();
  if (!caps || !caps.available) {
    return { skipped: "ai_unavailable" };
  }

  const useVision = blobs.length > 0;
  if (useVision && caps.tiers && caps.tiers.vision === false) {
    return { skipped: "vision_unavailable" };
  }

  const extracted = homestead.ai.extract({
    tier: useVision ? "vision" : "fast",
    blobs: useVision ? blobs.slice(0, 3) : undefined,
    text: text || undefined,
    system:
      "You extract culinary recipes into structured JSON for ingredient scaling. " +
      "Convert fractions like 1/2 to decimals (0.5) in qty. Put section headings like " +
      "'For the sauce' in each ingredient's group field. Keep steps concise and ordered. " +
      "Do not invent ingredients or timings that are not present.",
    prompt: useVision
      ? "Read these recipe image(s) together and extract the full structured recipe."
      : "Extract the structured recipe from the provided text.",
    schema: RECIPE_SCHEMA,
    max_tokens: 1800,
  });

  const data = (extracted && extracted.data) || {};
  const ingredients = Array.isArray(data.parsed_ingredients)
    ? data.parsed_ingredients.map(sanitizeIngredient).filter(Boolean)
    : [];
  const steps = Array.isArray(data.steps)
    ? data.steps.map((s) => (typeof s === "string" ? s.trim() : "")).filter(Boolean)
    : [];
  const tags = Array.isArray(data.tags)
    ? data.tags
        .map((t) => (typeof t === "string" ? t.trim().toLowerCase() : ""))
        .filter(Boolean)
    : [];

  return {
    recipe: {
      title: typeof data.title === "string" && data.title.trim() ? data.title.trim() : "Untitled Recipe",
      source_pointer: typeof data.source_pointer === "string" ? data.source_pointer.trim() : "",
      prep_time: typeof data.prep_time === "string" ? data.prep_time.trim() : "",
      cook_time: typeof data.cook_time === "string" ? data.cook_time.trim() : "",
      servings: typeof data.servings === "string" ? data.servings.trim() : "",
      tags,
      method: typeof data.method === "string" ? data.method.trim() : "",
      parsed_ingredients: ingredients,
      steps,
    },
    tier: extracted && extracted.tier,
    provider_kind: extracted && extracted.provider_kind,
  };
}

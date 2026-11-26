// Kitchen Mesh Bridge: pushes a recipe's ingredients straight onto the
// family's shared `grocery_items` collection (when Grocery List is installed)
// and records provenance links via `homestead.links.create`.

function formatQuantity(ing, scale) {
  if (typeof ing.qty !== "number" || !Number.isFinite(ing.qty) || ing.qty <= 0) {
    return "";
  }
  const scaled = Math.round(ing.qty * scale * 100) / 100;
  return ing.unit ? `${scaled} ${ing.unit}` : String(scaled);
}

function run(event) {
  const input = (event && event.input) || {};
  const recipePath = typeof input.recipe_path === "string" ? input.recipe_path : "";
  const scale = typeof input.scale === "number" && input.scale > 0 ? input.scale : 1;
  if (!recipePath) {
    return { error: "recipe_path is required" };
  }
  const recipe = homestead.records.get(recipePath);
  if (!recipe || !Array.isArray(recipe.parsed_ingredients)) {
    return { error: "recipe not found or has no ingredients" };
  }
  const added = [];
  for (const ing of recipe.parsed_ingredients) {
    const name = (ing && (ing.item || ing.raw) || "").trim();
    if (!name) continue;
    const body = {
      item: name,
      checked: false,
      notes: `From recipe: ${recipe.title}`,
    };
    const qty = formatQuantity(ing, scale);
    if (qty) body.quantity = qty;
    const item = homestead.records.create("grocery_items", body);
    if (homestead.links && homestead.links.create) {
      homestead.links.create(recipe.path, "grocery_item", item.path);
    }
    added.push(item.path);
  }
  homestead.log(`Sent ${added.length} ingredients from "${recipe.title}" to grocery_items`);
  return { added: added.length, records: added };
}

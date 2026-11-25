import type { ParsedIngredient, RecipeDraft } from "./types";

const UNITS = new Set([
  "cup", "cups", "tbsp", "tablespoon", "tablespoons", "tsp", "teaspoon", "teaspoons",
  "oz", "ounce", "ounces", "lb", "lbs", "pound", "pounds", "g", "gram", "grams",
  "kg", "ml", "l", "liter", "liters", "clove", "cloves", "can", "cans",
  "slice", "slices", "piece", "pieces", "pinch", "dash", "bunch", "stalk", "stalks",
  "sprig", "sprigs", "package", "pkg", "stick", "sticks", "head", "jar", "bottle",
]);

const UNICODE_FRACTIONS: Record<string, number> = {
  "¼": 0.25, "½": 0.5, "¾": 0.75,
  "⅓": 1 / 3, "⅔": 2 / 3,
  "⅛": 0.125, "⅜": 0.375, "⅝": 0.625, "⅞": 0.875,
};

function parseNumberToken(tok?: string): number | null {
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

export function parseIngredientLine(line: string, group: string): ParsedIngredient | null {
  const raw = line.trim().replace(/^[-*•]\s*/, "");
  if (!raw) return null;

  const normalized = raw.replace(/(\d)([¼½¾⅓⅔⅛⅜⅝⅞])/g, "$1 $2");
  const tokens = normalized.split(/\s+/);
  let idx = 0;
  let qty: number | null = null;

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

  const out: ParsedIngredient = { item, raw };
  if (qty !== null) out.qty = Math.round(qty * 1000) / 1000;
  if (unit) out.unit = unit;
  if (notes) out.notes = notes;
  if (group) out.group = group;
  return out;
}

export function parseIngredientsBlock(text: string): ParsedIngredient[] {
  const out: ParsedIngredient[] = [];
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

export function formatScaledQty(value: number): string {
  if (typeof value !== "number" || !Number.isFinite(value)) return "";
  const whole = Math.floor(value);
  const frac = value - whole;
  const nice: [number, string][] = [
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
  let best: string | null = null;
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

export function formatIngredientsBlock(list?: ParsedIngredient[]): string {
  if (!Array.isArray(list) || list.length === 0) return "";
  const lines: string[] = [];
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

export function formatIngredientDisplay(ing: ParsedIngredient, scale: number): string {
  if (typeof ing.qty === "number" && Number.isFinite(ing.qty)) {
    const scaled = formatScaledQty(ing.qty * scale);
    const base = [scaled, ing.unit || "", ing.item || ""].filter(Boolean).join(" ");
    return ing.notes ? `${base}, ${ing.notes}` : base;
  }
  return ing.raw || ing.item || "";
}

export function parsePlainTextRecipe(text: string): RecipeDraft {
  const lines = text.split(/\r?\n/).map((l) => l.trim());
  const nonEmpty = lines.filter(Boolean);
  const title = nonEmpty[0] || "Imported Recipe";

  let mode: "header" | "ingredients" | "steps" | "notes" = "header";
  const ingLines: string[] = [];
  const stepLines: string[] = [];
  const noteLines: string[] = [];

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

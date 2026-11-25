export interface StoreSection {
  id: string;
  label: string;
  description: string;
}

export const STORE_SECTIONS: StoreSection[] = [
  { id: "produce", label: "Produce", description: "Fresh fruit, vegetables, fresh herbs, salad." },
  { id: "bakery", label: "Bakery", description: "Bread, rolls, bagels, tortillas, cakes, pastries." },
  { id: "deli", label: "Deli", description: "Sliced deli meat and cheese, prepared meals, hummus, fresh dips." },
  { id: "meat-seafood", label: "Meat & Seafood", description: "Raw meat, poultry, fish, shellfish, bacon, sausage." },
  { id: "dairy-eggs", label: "Dairy & Eggs", description: "Milk, cheese, yogurt, butter, cream, eggs, refrigerated milk alternatives." },
  { id: "frozen", label: "Frozen", description: "Frozen meals, frozen vegetables and fruit, ice cream, frozen pizza." },
  { id: "pantry", label: "Pantry", description: "Canned and jarred food, pasta, rice, grains, cereal, baking supplies, oils, spices, sauces, condiments." },
  { id: "snacks", label: "Snacks", description: "Chips, crackers, cookies, candy, nuts, granola bars." },
  { id: "beverages", label: "Beverages", description: "Water, soda, juice, coffee, tea, beer, wine." },
  { id: "household", label: "Household", description: "Cleaning supplies, paper towels, toilet paper, laundry, trash bags, foil, batteries." },
  { id: "personal-care", label: "Personal Care", description: "Soap, shampoo, toothpaste, deodorant, medicine, vitamins, first aid." },
  { id: "baby", label: "Baby", description: "Diapers, wipes, formula, baby food." },
  { id: "pets", label: "Pets", description: "Pet food, treats, litter." },
  { id: "other", label: "Other", description: "Anything that fits none of the other sections." },
];

const SECTION_BY_KEY = new Map<string, StoreSection>();
const SECTION_RANK = new Map<string, number>();

STORE_SECTIONS.forEach((sec, idx) => {
  SECTION_BY_KEY.set(sec.id, sec);
  SECTION_BY_KEY.set(sec.label.toLowerCase(), sec);
  SECTION_RANK.set(sec.id, idx);
  SECTION_RANK.set(sec.label.toLowerCase(), idx);
});
SECTION_BY_KEY.set("dairy", STORE_SECTIONS[4]);
SECTION_RANK.set("dairy", 4);

export const MAX_IMAGE_BYTES = 20 * 1024 * 1024;
export const CONFETTI_COLORS = ["#1F6F5C", "#E07A5F", "#F2CC8F", "#3D405B", "#81B29A"];

export function findSection(aisle?: string | null): StoreSection | null {
  if (!aisle || typeof aisle !== "string") return null;
  const key = aisle.trim().toLowerCase();
  return SECTION_BY_KEY.get(key) || null;
}

export function sectionRank(aisle?: string | null): number {
  if (!aisle || typeof aisle !== "string" || !aisle.trim()) return -1;
  const key = aisle.trim().toLowerCase();
  if (SECTION_RANK.has(key)) return SECTION_RANK.get(key)!;
  return STORE_SECTIONS.length;
}

export function sectionLabel(aisle?: string | null): string {
  const sec = findSection(aisle);
  return sec ? sec.label : (aisle || "").trim();
}

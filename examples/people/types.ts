export interface HomesteadResource {
  path: string;
  id: string;
  owner?: string;
  create_time?: string;
  update_time?: string;
  etag?: string;
  [field: string]: unknown;
}

export interface Contact extends HomesteadResource {
  name: string;
  aliases?: string[];
  account?: string | null;
  email?: string | null;
  phone?: string | null;
  birthday?: string | null;
  notes?: string | null;
  favorite?: boolean;
}

export interface Household extends HomesteadResource {
  name: string;
  members?: string[];
  line1?: string | null;
  line2?: string | null;
  city?: string | null;
  state?: string | null;
  postal_code?: string | null;
  country?: string | null;
  wifi_network?: string | null;
}

export interface PersonRelationship extends HomesteadResource {
  person_a: string;
  person_b: string;
  kind: "partner" | "parent" | "sibling";
}

export interface HomesteadAccount extends HomesteadResource {
  display_name?: string;
  name?: string;
}

export interface PageClient {
  records: {
    listAll<T = HomesteadResource>(collection: string, opts?: Record<string, unknown>): Promise<T[]>;
    create<T = HomesteadResource>(collection: string, body: Record<string, unknown>): Promise<T>;
    update<T = HomesteadResource>(path: string, patch: Record<string, unknown>): Promise<T>;
    delete(path: string): Promise<unknown>;
    watch(collection: string, onChange: (change: unknown) => void): () => void;
  };
}

export function formatAddress(h: Household): string {
  const lines: string[] = [];
  if (h.line1) lines.push(h.line1);
  if (h.line2) lines.push(h.line2);
  const cityState = [h.city, h.state].filter(Boolean).join(", ");
  const line3 = [cityState, h.postal_code].filter(Boolean).join(" ");
  if (line3) lines.push(line3);
  if (h.country) lines.push(h.country);
  return lines.join("\n");
}

export function initialsFor(name?: string): string {
  if (!name) return "?";
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return "?";
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase();
  return `${parts[0][0]}${parts[parts.length - 1][0]}`.toUpperCase();
}

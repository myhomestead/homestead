export interface HomesteadResource {
  path: string;
  id: string;
  owner?: string;
  create_time?: string;
  update_time?: string;
  etag?: string;
  [field: string]: unknown;
}

export interface HsaReceipt extends HomesteadResource {
  merchant: string;
  service_date: string;
  amount: number;
  category: "Medical" | "Dental" | "Vision" | "Rx";
  patient?: string;
  person?: string;
  status: "Stored" | "Reimbursed";
  receipt_file?: string;
  source_document?: string;
  notes?: string;
}

export interface CharitableReceipt extends HomesteadResource {
  organization: string;
  organization_ein?: string;
  donation_date: string;
  tax_year?: number;
  gift_type: "Cash" | "Goods" | "Other";
  source: "Self" | "DAF";
  amount?: number;
  value_received?: number;
  description_of_property?: string;
  goods_or_services?: string;
  donor?: string;
  person?: string;
  status: "Unclaimed" | "Claimed";
  receipt_file?: string;
  source_document?: string;
  notes?: string;
}

export interface PersonAccount extends HomesteadResource {
  display_name?: string;
  name?: string;
}

export interface ChangeEvent<T = HomesteadResource> {
  op: "upsert" | "remove";
  path: string;
  record?: T;
}

export interface AiCapabilities {
  available: boolean;
  tiers?: { fast?: boolean; smart?: boolean; vision?: boolean };
}

export interface PageClient {
  records: {
    list<T = HomesteadResource>(collection: string, opts?: Record<string, unknown>): Promise<{ results: T[] }>;
    listAll<T = HomesteadResource>(collection: string, opts?: Record<string, unknown>): Promise<T[]>;
    create<T = HomesteadResource>(collection: string, body: Record<string, unknown>): Promise<T>;
    update<T = HomesteadResource>(path: string, patch: Record<string, unknown>): Promise<T>;
    delete(path: string): Promise<unknown>;
    watch<T = HomesteadResource>(
      collection: string,
      onChange: (change: ChangeEvent<T>) => void,
    ): () => void;
  };
  blobs: {
    upload(file: File | Blob): Promise<{ path: string; id: string }>;
    download(path: string): Promise<Blob>;
    url(path: string): string;
  };
  handlers: {
    run(handler: string, input?: unknown): Promise<{ status?: string; result?: Record<string, unknown>; error?: string }>;
  };
  ai: {
    capabilities(): Promise<AiCapabilities>;
    extract<T = Record<string, unknown>>(req: Record<string, unknown>): Promise<{ data?: T }>;
  };
}

export const MAX_FILE_BYTES = 10 * 1024 * 1024;
export const HSA_CATEGORIES = ["Medical", "Dental", "Vision", "Rx"] as const;
export const GIFT_TYPES = ["Cash", "Goods", "Other"] as const;

export function fmtMoney(n: unknown): string {
  const val = typeof n === "number" && Number.isFinite(n) ? n : 0;
  return `$${val.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

export function fmtDate(iso?: string): string {
  if (!iso) return "";
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? "" : d.toISOString().slice(0, 10);
}

export function todayDateStr(): string {
  return new Date().toISOString().slice(0, 10);
}

export function effectiveTaxYear(rec: CharitableReceipt): number {
  if (typeof rec.tax_year === "number" && Number.isInteger(rec.tax_year)) return rec.tax_year;
  const d = new Date(rec.donation_date || rec.create_time || Date.now());
  return Number.isNaN(d.getTime()) ? new Date().getFullYear() : d.getFullYear();
}

export function deductibleAmount(rec: CharitableReceipt): number {
  if (rec.source === "DAF") return 0;
  if (typeof rec.amount !== "number" || !Number.isFinite(rec.amount)) return 0;
  const received =
    typeof rec.value_received === "number" && Number.isFinite(rec.value_received)
      ? rec.value_received
      : 0;
  return Math.max(0, rec.amount - received);
}

export function needsValue(rec: CharitableReceipt): boolean {
  return typeof rec.amount !== "number" || !Number.isFinite(rec.amount) || rec.amount <= 0;
}

export function missingSubstantiation(rec: CharitableReceipt): boolean {
  const amt = typeof rec.amount === "number" && Number.isFinite(rec.amount) ? rec.amount : 0;
  return amt >= 250 && !rec.receipt_file && !rec.source_document;
}

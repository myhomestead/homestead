// Types for the Homestead SDK (app and shared pages) and for handlers.

/** Any record, as the API returns it: the type's fields plus these. */
export interface Resource {
  path: string;
  id: string;
  owner: "household" | `people/${string}`;
  create_time: string;
  update_time: string;
  delete_time?: string;
  etag: string;
  ext?: Record<string, Record<string, unknown>>;
  [field: string]: unknown;
}

export interface Money {
  amount: number;
  currency_code: string;
}

export interface ListOptions {
  /** A CEL filter, e.g. `merchant == "Costco" && total.amount > 100`. */
  filter?: string;
  /** Comma-separated fields, `-` for descending, e.g. `-purchase_time`. */
  order_by?: string;
  max_page_size?: number;
  page_token?: string;
  show_deleted?: boolean;
}

export interface ListResult<T = Resource> {
  results: T[];
  next_page_token?: string;
}

export interface Blob {
  path: string;
  id: string;
  sha256: string;
  size_bytes: number;
  content_type: string;
  owner: string;
  create_time: string;
}

export interface Records<R> {
  list(collection: string, options?: ListOptions): R extends Promise<unknown> ? Promise<ListResult> : ListResult;
  get(path: string): R extends Promise<unknown> ? Promise<Resource> : Resource;
  create(collection: string, body: Record<string, unknown>, options?: { id?: string }): R extends Promise<unknown> ? Promise<Resource> : Resource;
  /** JSON Merge Patch; pass the etag to fail if someone changed it first. */
  update(path: string, patch: Record<string, unknown>, options?: { etag?: string }): R extends Promise<unknown> ? Promise<Resource> : Resource;
  delete(path: string): R extends Promise<unknown> ? Promise<Resource> : Resource;
}

// ---- Pages -----------------------------------------------------------------

export class HomesteadError extends Error {
  status: number;
  title?: string;
}

export interface ShareContent {
  path: string;
  surface: string;
  display_name?: string;
  homestead?: string;
  data: unknown;
  files: string[];
  my_response?: unknown;
  update_time: string;
}

export interface PageClient {
  /** The hub's origin, e.g. http://localhost:8787. */
  hub: string;
  token(): string;
  me(): Promise<{ principal: string; role?: string; acting_for?: string }>;
  /** Runs a handler marked "from_pages" for the signed-in person. */
  runHandler(handler: string, input?: unknown): Promise<{ status: string; result?: unknown; error?: string }>;
  /** The app's own small JSON state (up to 256 KB), shared by its pages and handlers. */
  state: {
    get(): Promise<Record<string, unknown>>;
    update(patch: Record<string, unknown>): Promise<Record<string, unknown>>;
  };
  records: Records<Promise<unknown>> & { revisions(path: string): Promise<ListResult<unknown>> };
  blobs: {
    get(path: string): Promise<Blob>;
    /** A URL for <img src>, signed with this page's token. */
    url(path: string): string;
    upload(file: File | globalThis.Blob, options?: { owner?: string }): Promise<Blob>;
  };
  /** Set on a shared page (opened with ?share=). */
  share: null | {
    id: string;
    content(): Promise<ShareContent>;
    respond(response: unknown): Promise<unknown>;
  };
}

/** Signs the page in, redirecting through the hub if it needs a token. */
export function connect(options?: {
  token?: string;
  fetch?: typeof fetch;
  location?: Location;
  storage?: Storage | null;
  history?: History;
}): Promise<PageClient>;

export function hubOrigin(location?: Location): string;

// ---- Handlers --------------------------------------------------------------

export type HandlerEvent =
  | { type: "schedule"; schedule: string; time: string }
  | { type: "record.create" | "record.update" | "record.delete"; path: string; record: Resource }
  | { type: "call"; input: unknown; /** Set when one of the app's pages ran it. */ person?: string };

export interface Share {
  path: string;
  id: string;
  app: string;
  surface: string;
  people: string[];
  data: unknown;
  files: string[];
  open_link?: string;
  responses?: { person: string; response: unknown; update_time: string }[];
}

/** The global `homestead` object inside a handler. Calls are synchronous. */
export interface HandlerAPI {
  records: Records<unknown>;
  blobs: { get(path: string): Blob; readText(path: string): string };
  surfaces: {
    publish(
      surface: string,
      options: { people: string[]; data?: unknown; files?: string[]; expire_time?: string; share?: string },
    ): Share;
    get(share: string): Share;
  };
  notify(people: string | string[], message: string, options?: { share?: string; link?: string }): unknown[];
  state: {
    get(): Record<string, unknown>;
    update(patch: Record<string, unknown>): Record<string, unknown>;
  };
  log(...args: unknown[]): void;
}

declare global {
  // Available in handler files.
  const homestead: HandlerAPI;
}

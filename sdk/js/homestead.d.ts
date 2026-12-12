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

export interface HomesteadInfo {
  display_name: string;
  setup_complete?: boolean;
  lan_origin?: string;
  lan_ip?: string;
  [key: string]: unknown;
}

export interface FieldSchema {
  name: string;
  kind:
    | "string"
    | "enum"
    | "number"
    | "bool"
    | "timestamp"
    | "money"
    | "reference"
    | "array"
    | "object";
  required?: boolean;
  description?: string;
  values?: string[];
  collection?: string;
  of?: Omit<FieldSchema, "name" | "required" | "description">;
  fields?: FieldSchema[];
}

export interface CollectionSchema {
  name: string;
  type_name: string;
  id_prefix: string;
  description?: string;
  fields: FieldSchema[];
}

export interface ListOptions {
  /** A CEL filter, e.g. `merchant == "Costco" && total.amount > 100`. */
  filter?: string;
  /** Comma-separated fields, `-` for descending, e.g. `-purchase_time`. */
  order_by?: string;
  orderBy?: string;
  max_page_size?: number;
  maxPageSize?: number;
  page_token?: string;
  pageToken?: string;
  show_deleted?: boolean;
  showDeleted?: boolean;
}

export interface ListAllOptions extends ListOptions {
  /** Maximum total records to collect before stopping (default 10000). */
  limit?: number;
}

export interface ListResult<T = Resource> {
  results: T[];
  next_page_token?: string;
}

export interface ChangeEvent<T = Resource> {
  op: "upsert" | "remove";
  path: string;
  time?: string;
  cursor?: string;
  record?: T;
  /** True when emitted locally after flushing an offline mutation. */
  local?: boolean;
}

export interface WatchOptions {
  /** Start from a specific change cursor instead of the current tail. */
  since?: string | number;
  /** Server long-poll wait seconds (default 25, max 30). */
  wait?: number;
  /** Initial retry backoff in milliseconds on transient errors (default 1000). */
  initialBackoffMs?: number;
  /** Maximum retry backoff in milliseconds (default 15000). */
  maxBackoffMs?: number;
  /** Optional error observer called before retry backoff. */
  onError?: (error: unknown) => void;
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

export interface Link {
  from_path: string;
  relation: string;
  to_path: string;
}

export interface LinkListOptions {
  relation?: string;
  direction?: "from" | "to" | "both";
}

export interface PublishSurfaceOptions {
  people: string[];
  data?: unknown;
  files?: string[];
  expire_time?: string;
  expireTime?: string;
  share?: string;
}

export interface Records<R> {
  list(collection: string, options?: ListOptions): R extends Promise<unknown> ? Promise<ListResult> : ListResult;
  get(path: string): R extends Promise<unknown> ? Promise<Resource> : Resource;
  create(collection: string, body: Record<string, unknown>, options?: { id?: string }): R extends Promise<unknown> ? Promise<Resource> : Resource;
  /** JSON Merge Patch; pass the etag to fail if someone changed it first. */
  update(path: string, patch: Record<string, unknown>, options?: { etag?: string }): R extends Promise<unknown> ? Promise<Resource> : Resource;
  delete(path: string): R extends Promise<unknown> ? Promise<Resource> : Resource;
}

export interface AiCapabilities {
  available: boolean;
  tiers: { fast: boolean; smart: boolean; vision: boolean };
  local_only: boolean;
  remaining_today: number;
}

export interface AiUsage {
  input_tokens: number;
  output_tokens: number;
}

export interface AiGenerateRequest {
  prompt: string;
  system?: string;
  tier?: "fast" | "smart" | "vision";
  schema?: Record<string, unknown>;
  blobs?: string[];
  max_tokens?: number;
}

export interface AiGenerateResponse<T = Record<string, unknown>> {
  text?: string;
  data?: T;
  tier: string;
  provider_kind: "local" | "cloud" | "sandbox_stub";
  usage: AiUsage;
}

export interface AiClassifyRequest {
  text: string;
  labels: string[];
  context?: string;
  tier?: "fast" | "smart";
}

export interface AiClassifyResponse {
  label: string;
  confidence: number;
}

export interface AiExtractRequest {
  prompt?: string;
  text?: string;
  system?: string;
  blobs?: string[];
  schema: Record<string, unknown>;
  tier?: "fast" | "smart" | "vision";
  max_tokens?: number;
}

export interface AiExtractResponse<T = Record<string, unknown>> {
  data: T;
  tier?: string;
  provider_kind?: "local" | "cloud" | "sandbox_stub";
  usage?: AiUsage;
}

export interface PageAiClient {
  capabilities(): Promise<AiCapabilities>;
  available(): Promise<boolean>;
  generate<T = Record<string, unknown>>(req: AiGenerateRequest): Promise<AiGenerateResponse<T>>;
  stream<T = Record<string, unknown>>(
    req: AiGenerateRequest,
    onDelta?: (chunk: { text: string }) => void,
    options?: { signal?: AbortSignal },
  ): Promise<AiGenerateResponse<T>>;
  classify(req: AiClassifyRequest): Promise<AiClassifyResponse>;
  extract<T = Record<string, unknown>>(req: AiExtractRequest): Promise<AiExtractResponse<T>>;
}

export interface HandlerAiAPI {
  available(): boolean;
  capabilities(): AiCapabilities;
  generate<T = Record<string, unknown>>(req: AiGenerateRequest): AiGenerateResponse<T>;
  classify(req: AiClassifyRequest): AiClassifyResponse;
  extract<T = Record<string, unknown>>(req: AiExtractRequest): AiExtractResponse<T>;
}

// ---- Pages -----------------------------------------------------------------

export class HomesteadError extends Error {
  status: number;
  title?: string;
  code?: string;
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

export interface OfflineMutation {
  id: number;
  op: "create" | "update" | "delete" | "undelete" | "state_update";
  collection?: string;
  path?: string;
  tempPath?: string | null;
  body?: Record<string, unknown>;
  opts?: Record<string, unknown>;
  created_at: string;
  updated_at?: string;
  attempts: number;
  last_error?: string;
}

export interface OfflineConflict {
  id: number;
  mutation: OfflineMutation;
  status: number;
  message: string;
  failed_at: string;
}

export interface OfflineStatus {
  online: boolean;
  pending: number;
  syncing: boolean;
  lastSyncTime: string | null;
  conflicts: OfflineConflict[];
}

export interface OfflineSyncResult {
  synced: number;
  remaining: number;
  conflicts: OfflineConflict[];
}

export interface OfflineController {
  status(): OfflineStatus;
  subscribe(listener: (status: OfflineStatus) => void): () => void;
  sync(): Promise<OfflineSyncResult>;
  pending(): Promise<OfflineMutation[]>;
  isPending(path: string): boolean;
  clearCache(options?: { includePending?: boolean }): Promise<void>;
  discardConflict(id: number): Promise<void>;
}

export interface PageClient {
  /** The hub's origin, e.g. http://localhost:8787. */
  hub: string;
  token(): string;
  me(): Promise<{ principal: string; role?: string; acting_for?: string; scopes?: string[] }>;
  /** Returns household info such as `display_name`. */
  info(): Promise<HomesteadInfo>;
  /** Returns live collection schemas visible in this Homestead. */
  types(): Promise<ListResult<CollectionSchema>>;
  /** Offline cache & queued-mutation sync state. */
  offline: OfflineController;
  /** Runs a handler marked "from_pages" for the signed-in person. */
  runHandler(handler: string, input?: unknown): Promise<{ status: string; result?: unknown; error?: string }>;
  handlers: {
    run(handler: string, input?: unknown): Promise<{ status: string; result?: unknown; error?: string }>;
  };
  /** The app's own small JSON state (up to 256 KB), shared by its pages and handlers. */
  state: {
    get(): Promise<Record<string, unknown>>;
    update(patch: Record<string, unknown>): Promise<Record<string, unknown>>;
  };
  records: Records<Promise<unknown>> & {
    listAll<T = Resource>(collection: string, options?: ListAllOptions): Promise<T[]>;
    undelete(path: string): Promise<Resource>;
    revisions(path: string): Promise<ListResult<unknown>>;
    /** Long-polls `/v1/changes` for updates to `collection` (or `"*"` for all). Returns `unsubscribe()`. */
    watch<T = Resource>(
      collection: string,
      onChange: (change: ChangeEvent<T>) => void | Promise<void>,
      options?: WatchOptions,
    ): () => void;
  };
  blobs: {
    get(path: string): Promise<Blob>;
    /** A URL for <img src>, signed with this page's token. */
    url(path: string): string;
    upload(file: File | globalThis.Blob, options?: { owner?: string }): Promise<Blob>;
    download(path: string): Promise<globalThis.Blob>;
    downloadText(path: string): Promise<string>;
    /** Extracts safe PDF/text metadata and preview text for a stored blob. */
    inspect(path: string): Promise<Record<string, unknown>>;
    reprocess(path: string): Promise<Record<string, unknown>>;
    delete(path: string): Promise<Record<string, unknown>>;
  };
  surfaces: {
    /** Publishes or updates a declared surface. */
    publish(surface: string, options: PublishSurfaceOptions): Promise<Share>;
    /** Fetches one of this app's published shares and its responses. */
    get(share: string): Promise<Share>;
  };
  /** Homestead-brokered AI helpers (requires `ai:use`, plus `ai:vision` & `blobs:read` for blobs). */
  ai: PageAiClient;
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
  nav?: boolean;
  offline?: boolean;
  offlineStore?: unknown;
}): Promise<PageClient>;

export function createMemoryOfflineStore(): unknown;

export function hubOrigin(location?: Location): string;

// ---- Handlers --------------------------------------------------------------

export type HandlerEvent =
  | { type: "schedule"; schedule: string; time: string }
  | { type: "record.create" | "record.update" | "record.delete"; path: string; record: Resource; actor: string }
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
  links: {
    create(fromPath: string, relation: string, toPath: string): Link;
    list(path: string, options?: LinkListOptions): Link[];
    delete(fromPath: string, relation: string, toPath: string): { deleted: boolean; from_path: string; relation: string; to_path: string };
  };
  blobs: { get(path: string): Blob; readText(path: string): string };
  surfaces: {
    publish(surface: string, options: PublishSurfaceOptions): Share;
    get(share: string): Share;
  };
  state: {
    get(): Record<string, unknown>;
    update(patch: Record<string, unknown>): Record<string, unknown>;
  };
  /** Homestead-brokered AI helpers (requires `ai:use`, plus `ai:vision` & `blobs:read` for blobs). */
  ai: HandlerAiAPI;
  log(...args: unknown[]): void;
}

declare global {
  // Available in handler files.
  const homestead: HandlerAPI;
}

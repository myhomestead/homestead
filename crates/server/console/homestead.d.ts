// Types for the Homestead SDK.

/** Branded AEP-122 canonical resource path, e.g. `recipes/rp8f3k2m9q`. */
export type ResourcePath<C extends string = string> = `${C}/${string}`;

/** Branded AEP-122 path for content-addressed blobs (`blobs/...`). */
export type BlobPath = ResourcePath<"blobs">;

/** Any record, as the API returns it: the type's fields plus these. */
export interface Resource {
  path: string;
  /** Canonical parent resource path on nested records (omitted on top-level records). */
  parent?: string;
  id: string;
  owner: "household" | `people/${string}` | `users/${string}` | `groups/${string}` | `apps/${string}` | `superusers/${string}`;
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
    | "integer"
    | "bool"
    | "timestamp"
    | "money"
    | "reference"
    | "array"
    | "object";
  required?: boolean;
  description?: string;
  searchable?: boolean;
  /** Static default value applied on record creation when omitted or null. */
  default?: unknown;
  /** When true on a string or timestamp field, stamps the current RFC 3339 UTC timestamp on create. */
  default_now?: boolean;
  /** When true, once set to a non-null value on a record, the field cannot be changed or cleared on PATCH. */
  immutable?: boolean;
  values?: string[];
  collection?: string;
  of?: Omit<FieldSchema, "name" | "required" | "description" | "searchable" | "default" | "default_now" | "immutable">;
  fields?: FieldSchema[];
  /** String constraints (character counts are Unicode scalar values). */
  min_length?: number;
  max_length?: number;
  pattern?: string;
  /** Numeric constraints (for `number` and `integer` kinds). */
  minimum?: number;
  maximum?: number;
  exclusive_minimum?: number;
  exclusive_maximum?: number;
  multiple_of?: number;
  /** Array constraints (for `array` kind). */
  min_items?: number;
  max_items?: number;
  unique_items?: boolean;
}

export type DefaultPosture = "owner_and_grants" | "admin_only" | "authenticated_read" | "custom";

export interface VerbPolicy {
  /** CEL boolean expression: if false, the action is denied. */
  allow?: string;
  /** CEL explicit forbid expression: if true, always denies regardless of allow or allow grants. */
  deny?: string;
  /** CEL boolean expression (mutating verbs): if true, downgrades Allow -> RequireProposal. */
  require_proposal?: string;
}

export interface FieldPolicy {
  /** CEL boolean expression: if false, this field is redacted from read responses. */
  read?: string;
  /** CEL boolean expression: if false, setting/modifying this field is denied. */
  write?: string;
  /** CEL boolean expression: if true, modifying this field stages a Proposal. */
  require_proposal?: string;
}

export interface ApprovePolicy {
  /** CEL boolean expression deciding which non-superuser humans may approve proposals on this collection. */
  allow?: string;
  /** CEL boolean expression that blocks approval when true (overrides allow and superuser break-glass). */
  deny?: string;
}

export interface CollectionPolicy {
  default_posture?: DefaultPosture;
  read?: VerbPolicy;
  create?: VerbPolicy;
  update?: VerbPolicy;
  delete?: VerbPolicy;
  approve?: ApprovePolicy;
  fields?: Record<string, FieldPolicy>;
}

export interface Group {
  path: `groups/${string}`;
  id: string;
  display_name: string;
  description: string;
  create_time: string;
  update_time: string;
}

export interface GroupMember {
  group: `groups/${string}`;
  member: string;
  role: "member" | "manager";
  expire_time?: string;
  create_time: string;
}

export interface GroupDetail extends Group {
  members: GroupMember[];
}

export type GrantEffect = "allow" | "require_proposal" | "deny";

export interface Grant {
  path: `grants/${string}`;
  id: string;
  subject: string;
  resource: string;
  verbs: string[];
  effect: GrantEffect;
  fields?: string[];
  condition?: string;
  granted_by: string;
  expire_time?: string;
  create_time: string;
}

export interface CreateGrantInput {
  subject: string;
  resource: string;
  verbs?: string[];
  effect?: GrantEffect;
  fields?: string[];
  condition?: string;
  expire_time?: string;
}

export interface AttenuateTokenOptions {
  scopes?: string[];
  ttl_seconds?: number;
  expire_time?: string;
  cel_constraint?: string;
}

export interface IssuedToken {
  token: string;
  expire_time?: string;
  principal: string;
  scopes?: string[];
  cel_constraint?: string;
}

export interface ExplainPolicyInput {
  /** Optional actor path to simulate (admin-only for other actors; omit or `"self"` to explain yourself). */
  actor?: string;
  verb: "read" | "create" | "update" | "extend" | "delete";
  resource: string;
  input?: Record<string, unknown>;
}

export interface PolicyExplainStep {
  layer: string;
  rule: string;
  result: string;
  field?: string;
}

export interface PolicyExplainResult {
  decision: "allow" | "require_proposal" | "deny";
  reason?: string;
  sql_pushdown: boolean;
  redacted_fields: string[];
  trace: PolicyExplainStep[];
}

export interface CollectionSchema {
  name: string;
  /** Optional parent collection key for nested subcollections (e.g. `projects` or `users`). */
  parent?: string;
  type_name: string;
  id_prefix: string;
  description?: string;
  fields: FieldSchema[];
  policy?: CollectionPolicy | null;
}

export interface ProblemDetails {
  type?: string;
  title: string;
  status: number;
  detail?: string;
  code?: string;
}

/** AEP-151 Long-Running Operation returned on `202 Accepted`. */
export interface Operation<T = unknown> {
  path: `operations/${string}`;
  id: string;
  done: boolean;
  metadata: {
    kind?: string;
    proposal?: `proposals/${string}`;
    actor?: string;
    reason?: string;
    title?: string;
    create_time?: string;
    update_time?: string;
    [key: string]: unknown;
  };
  response?: T;
  error?: ProblemDetails;
}

export type ProposalChange =
  | { op: "record_create"; collection: string; parent?: string; id?: string; body: Record<string, unknown> }
  | { op: "record_update"; path: string; patch: Record<string, unknown>; base_etag?: string }
  | { op: "record_delete"; path: string; base_etag?: string; force?: boolean }
  | { op: "record_undelete"; path: string; base_etag?: string }
  | { op: "link_create"; from_path: string; relation: string; to_path: string }
  | { op: "link_delete"; from_path: string; relation: string; to_path: string }
  | { op: "schema_create"; spec: Partial<CollectionSchema> & { name: string; fields: FieldSchema[] } }
  | { op: "schema_update"; name: string; patch: Partial<CollectionSchema> }
  | { op: "schema_delete"; name: string; force?: boolean }
  | { op: "blob_delete"; path: string }
  | { op: "blueprint_apply"; manifest: string | Record<string, unknown>; options?: Record<string, unknown> };

export interface ProposalComment {
  id: string;
  proposal_id: string;
  author: string;
  kind: "comment" | "request_changes" | "revision" | "undo";
  body: string;
  create_time: string;
}

export interface Proposal {
  path: `proposals/${string}`;
  id: string;
  operation: `operations/${string}`;
  operation_id: string;
  status: "pending" | "needs_revision" | "approved" | "rejected" | "cancelled" | "expired";
  title: string;
  reason: string;
  policy_reason: string;
  derived_from: string[];
  changes: ProposalChange[];
  proposed_by: string;
  acting_person?: string;
  target_owner: string;
  approvers?: string[];
  decided_by?: string;
  decision_note?: string;
  edited_by_approver: boolean;
  can_undo?: boolean;
  undone_by?: string;
  undone_time?: string;
  create_time: string;
  update_time: string;
  expire_time: string;
}

export interface ProposalDetail extends Proposal {
  current_snapshots: Record<string, Resource>;
  comments: ProposalComment[];
}

export type AgentMode = "active" | "propose_only" | "read_only" | "paused";

export interface AgentWriteLimits {
  app_id: string;
  max_writes_per_hour?: number | null;
  max_deletes_per_day?: number | null;
  on_limit: "deny" | "require_proposal";
  update_time: string;
}

export interface AgentGuardrails {
  agent_mode: AgentMode;
  update_time?: string;
  write_limits?: AgentWriteLimits[];
}

export interface WaitOperationOptions {
  /** Wait for an AEP-151 Operation to finish and unwrap `response` (or throw on `error`). */
  wait?: boolean;
  timeoutMs?: number;
  pollIntervalMs?: number;
  signal?: AbortSignal;
}

export interface CreateProposalRequest {
  title?: string;
  reason?: string;
  derived_from?: string[];
  approvers?: string[];
  changes: ProposalChange[];
}

export interface ReviseProposalInput {
  changes: ProposalChange[];
  title?: string;
  reason?: string;
  note?: string;
}

export interface ApproveProposalOptions {
  edits?: ProposalChange[];
  note?: string;
  force?: boolean;
}

export interface CelTimestamp {
  __celTimestamp: string;
}

export interface CelExpr {
  __celExpr: true;
  toString(): string;
  and(other: CelExpr | string): CelExpr;
  or(other: CelExpr | string): CelExpr;
  not(): CelExpr;
}

export interface CelField<V = unknown> {
  eq(value: V | CelTimestamp | null): CelExpr;
  ne(value: V | CelTimestamp | null): CelExpr;
  lt(value: V | CelTimestamp): CelExpr;
  lte(value: V | CelTimestamp): CelExpr;
  gt(value: V | CelTimestamp): CelExpr;
  gte(value: V | CelTimestamp): CelExpr;
  contains(value: V extends (infer U)[] ? U : string | number | boolean): CelExpr;
  startsWith(prefix: string): CelExpr;
  endsWith(suffix: string): CelExpr;
  in(values: readonly (V | CelTimestamp | null)[]): CelExpr;
  isNull(): CelExpr;
  isNotNull(): CelExpr;
  path(): string;
}

export type CelBuilder<T> = {
  [K in keyof T]-?: NonNullable<T[K]> extends Record<string, unknown>
    ? CelField<T[K]> & CelBuilder<NonNullable<T[K]>>
    : CelField<T[K]>;
};

export type ExpandOption = string | string[];

export type IncludedMap = Record<string, Resource | Blob>;

export interface ExpandOptions {
  /** Reference field paths (depth <= 2) or `links:<relation>` / `links:*` to side-load into `included`. */
  expand: ExpandOption;
}

export interface ExpandedRecordResult<T = Resource> {
  record: T;
  included: IncludedMap;
  links?: Record<string, Link[]>;
}

export interface BlobUrlOptions {
  variant?: "thumb" | "view" | "poster" | "original";
  format?: "jpeg" | "webp" | "png";
}

export interface ListOptions<T = Resource> {
  /** Optional parent resource path for nested collections (e.g. `projects/pr1` or `projects/-` for AEP-159 wildcard). */
  parent?: string;
  /** A CEL filter string or `cel` expression, e.g. `merchant == "Costco" && total.amount > 100`. */
  filter?: string | CelExpr;
  /** Type-safe AEP-160 CEL filter builder callback. */
  where?: ((fields: CelBuilder<T>) => CelExpr | string) | CelExpr | string;
  /** Comma-separated fields, `-` for descending, e.g. `-purchase_time`. */
  order_by?: string;
  orderBy?: string;
  max_page_size?: number;
  maxPageSize?: number;
  pageSize?: number;
  page_token?: string;
  pageToken?: string;
  show_deleted?: boolean;
  showDeleted?: boolean;
  /** Reference fields (including `parent`, depth <= 2) or `links:<relation>` / `links:*` to side-load into `included`. */
  expand?: ExpandOption;
}

export interface ListAllOptions<T = Resource> extends ListOptions<T> {
  /** Maximum total records to collect before stopping (default 10000). */
  limit?: number;
}

export type SearchMode = "auto" | "hybrid" | "fts" | "semantic";

export interface SearchHit {
  path: string;
  collection: string;
  id?: string;
  owner?: string;
  title?: string;
  snippet?: string;
  rank?: number;
  score?: number;
  match_source?: "fts" | "semantic" | "hybrid";
  update_time?: string;
  fields?: Record<string, unknown>;
}

export interface SearchOptions {
  collections?: string[];
  collection?: string | string[];
  filter?: string;
  mode?: SearchMode;
  search_mode?: SearchMode;
  searchMode?: SearchMode;
  fields?: string | string[];
  recency_boost?: boolean;
  recencyBoost?: boolean;
  max_page_size?: number;
  maxPageSize?: number;
  limit?: number;
}

export interface SearchResponse {
  results: SearchHit[];
  mode_used: "fts" | "hybrid" | "semantic";
}

export interface ReindexSearchOptions {
  collection?: string;
  force?: boolean;
}

export interface ReindexSearchReport {
  fts_indexed: number;
  embeddings_indexed: number;
  embeddings_skipped: number;
  model_id?: string | null;
}

export interface ListResult<T = Resource> {
  results: T[];
  next_page_token?: string;
  /** Side-loaded referenced records and blobs keyed by canonical AEP-122 path when `expand` is requested. */
  included?: IncludedMap;
  /** Visible cross-record links grouped by record path when `links:<relation>` or `links:*` is expanded. */
  links?: Record<string, Link[]>;
}

export interface ChangeEvent<T = Resource> {
  op: "upsert" | "remove";
  path: string;
  parent?: string;
  collection?: string;
  time?: string;
  cursor?: string;
  record?: T;
  /** True when emitted locally after flushing an offline mutation. */
  local?: boolean;
}

export interface WatchOptions<T = Resource> {
  /** Optional parent resource path prefix filter (e.g. `projects/pr1`). */
  parent?: string;
  /** Start from a specific change cursor instead of the current tail. */
  since?: string | number;
  /** Optional AEP-160 CEL filter string or `cel` builder evaluated server-side on SSE streams. */
  filter?: string | CelExpr | ((b: CelBuilder<T>) => CelExpr);
  /** Transport mode: `"auto"` (SSE with long-poll fallback, default), `"sse"`, or `"poll"`. */
  transport?: "auto" | "sse" | "poll";
  /** Server long-poll wait seconds when falling back to polling (default 25, max 30). */
  wait?: number;
  /** Initial retry backoff in milliseconds on transient errors (default 1000). */
  initialBackoffMs?: number;
  /** Maximum retry backoff in milliseconds (default 15000). */
  maxBackoffMs?: number;
  /** Called once the stream emits its initial `ready` cursor. */
  onReady?: (info: { cursor: string | null }) => void;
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
  create(collection: string, body: Record<string, unknown>, options?: { id?: string; parent?: string }): R extends Promise<unknown> ? Promise<Resource> : Resource;
  /** JSON Merge Patch; pass the etag to fail if someone changed it first. */
  update(path: string, patch: Record<string, unknown>, options?: { etag?: string }): R extends Promise<unknown> ? Promise<Resource> : Resource;
  delete(path: string, options?: { etag?: string; force?: boolean }): R extends Promise<unknown> ? Promise<Resource> : Resource;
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

export interface AiToolCall {
  id: string;
  type: "function";
  function: {
    name: string;
    arguments: string;
  };
}

export interface AiMessage {
  role: "system" | "user" | "assistant" | "tool";
  content?: string | null;
  name?: string;
  tool_call_id?: string;
  tool_calls?: AiToolCall[];
}

export interface AiGenerateRequest {
  prompt?: string;
  messages?: AiMessage[];
  system?: string;
  tier?: "fast" | "smart" | "vision";
  schema?: Record<string, unknown>;
  tools?: Record<string, unknown>[];
  tool_choice?: string | Record<string, unknown>;
  blobs?: string[];
  max_tokens?: number;
}

export interface AiGenerateResponse<T = Record<string, unknown>> {
  text?: string;
  data?: T;
  tool_calls?: AiToolCall[];
  finish_reason?: string;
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

export interface OAuthOptions {
  mode: "oauth";
  clientName?: string;
  redirectUri?: string;
  scope?: string;
  storage?: Storage | null;
  storageKey?: string;
  location?: Location;
  history?: History;
}

export interface OAuthController {
  isSignedIn(): boolean;
  token(): string | null;
  signIn(options?: { redirectUri?: string; redirect?: boolean }): Promise<{ url: string; state: string }>;
  handleCallback(callbackUrl?: string): Promise<Record<string, unknown> | null>;
  refresh(): Promise<string | null>;
  signOut(): Promise<void>;
}

export interface CollectionOptions {
  /** Parent resource path for nested collections (e.g. `projects/pr1`, or `projects/-` for AEP-159 wildcard reads). */
  parent?: string;
}

export interface ParentScopeClient<Schema extends Record<string, Resource> = Record<string, Resource>> {
  parent: string;
  collection<T extends Resource = Resource>(name: string): CollectionClient<T, string>;
  /** Nested sub-parent scope helper. */
  child?(segment: string, id: string): ParentScopeClient<Schema>;
}

export interface CollectionClient<T extends Resource = Resource, P extends string = string> {
  name: string;
  parent?: string;
  list(options?: ListOptions<T>): Promise<ListResult<T>>;
  listAll(options?: ListAllOptions<T>): Promise<T[]>;
  iterate(options?: ListAllOptions<T>): AsyncGenerator<T, void, unknown>;
  get(pathOrId: P | string): Promise<T>;
  get(pathOrId: P | string, options: ExpandOptions): Promise<ExpandedRecordResult<T>>;
  batchGet(pathsOrIds: (P | string)[]): Promise<T[]>;
  batchGet(pathsOrIds: (P | string)[], options: ExpandOptions): Promise<ListResult<T>>;
  create(body: Record<string, unknown>, options?: { id?: string; parent?: string } & WaitOperationOptions): Promise<T | Operation<T>>;
  update(pathOrId: P | string, patch: Record<string, unknown>, options?: { etag?: string } & WaitOperationOptions): Promise<T | Operation<T>>;
  mutate(
    pathOrId: P | string,
    updater: (current: T) => Record<string, unknown> | null | undefined | Promise<Record<string, unknown> | null | undefined>,
    options?: { maxRetries?: number },
  ): Promise<T | Operation<T>>;
  delete(pathOrId: P | string, options?: { etag?: string; force?: boolean } & WaitOperationOptions): Promise<T | Operation<T>>;
  undelete(pathOrId: P | string, options?: { etag?: string } & WaitOperationOptions): Promise<T | Operation<T>>;
  revisions(pathOrId: P | string): Promise<ListResult<unknown>>;
  watch(onChange: (change: ChangeEvent<T>) => void | Promise<void>, options?: WatchOptions<T>): () => void;
  /** Invokes a collection-level (`POST /v1/{collection}:{name}`) or record-level (`POST /v1/{collection}/{id}:{name}`) Custom Action. */
  action<R = Record<string, unknown>>(actionName: string, input?: Record<string, unknown>, options?: WaitOperationOptions): Promise<R | Operation<R>>;
  action<R = Record<string, unknown>>(actionName: string, recordIdOrPath: P | string, input?: Record<string, unknown>, options?: WaitOperationOptions): Promise<R | Operation<R>>;
}

type PathCollectionKey<P extends string> =
  P extends `${infer Seg}/${string}/${infer Rest}`
    ? `${Seg}/${PathCollectionKey<Rest>}`
    : P extends `${infer Seg}/${string}`
      ? Seg
      : never;

type PathToRecord<Schema extends Record<string, Resource>, P extends string> =
  PathCollectionKey<P> extends keyof Schema
    ? Schema[PathCollectionKey<P>]
    : Resource;

export type SignupMode = "open" | "invite_only" | "closed";

export interface Superuser {
  path: string;
  id: string;
  email: string;
  display_name: string;
  create_time: string;
  update_time: string;
}

export interface AuthUser extends Resource {
  email?: string;
  email_verified?: boolean;
  display_name: string;
  avatar?: string;
  disabled?: boolean;
}

export interface AuthSettings {
  signup_mode: SignupMode;
  password_min_length: number;
  require_email_verification: boolean;
  allow_passkeys: boolean;
  oauth_providers: Record<string, unknown>[];
  update_time: string;
}

export interface PublicAuthConfig {
  has_superuser: boolean;
  signup_mode: SignupMode;
  password_min_length: number;
  allow_passkeys: boolean;
  oauth_providers: Record<string, unknown>[];
}

export interface AuthSessionResponse {
  token: string;
  expire_time?: string;
  user?: AuthUser;
  superuser?: Superuser;
}

export interface AuthMeResponse {
  kind: "superuser" | "user" | "person" | "app" | "agent" | "share" | string;
  principal: string;
  is_superuser: boolean;
  is_agent: boolean;
  groups: string[];
  user?: AuthUser;
  superuser?: Superuser;
  has_password?: boolean;
  scopes?: string[];
}

export interface VerificationTokenResult {
  id: string;
  token: string;
  kind: string;
  principal?: string;
  email?: string;
  groups?: string[];
  metadata?: Record<string, unknown>;
  expire_time: string;
}

export interface UserInvite {
  id: string;
  email?: string;
  groups?: string[];
  metadata?: Record<string, unknown>;
  created_by: string;
  create_time: string;
  expire_time: string;
  consumed_time?: string;
  principal?: string;
  status: "pending" | "accepted" | "expired" | string;
}

export interface AuthApi extends Partial<OAuthController> {
  setToken(token: string | null): void;
  config(): Promise<PublicAuthConfig>;
  me(): Promise<AuthMeResponse>;
  signUp(input: { email: string; password: string; display_name?: string; invite_token?: string; set_cookie?: boolean }): Promise<AuthSessionResponse>;
  signInWithPassword(input: { email: string; password: string; set_cookie?: boolean }): Promise<AuthSessionResponse>;
  signInSuperuser(input: { email: string; password: string; set_cookie?: boolean }): Promise<AuthSessionResponse>;
  bootstrapSuperuser(input: { email: string; password: string; display_name?: string; setup_code?: string; set_cookie?: boolean }): Promise<AuthSessionResponse>;
  signOut(): Promise<{ signed_out: boolean }>;
  changePassword(input: { current_password: string; new_password: string; revoke_other_sessions?: boolean }): Promise<{ changed: boolean }>;
  requestPasswordReset(input: { email: string }): Promise<{ requested: boolean }>;
  confirmPasswordReset(input: { token: string; new_password: string }): Promise<{ reset: boolean }>;
  createInvite(input?: { email?: string; groups?: string[]; metadata?: Record<string, unknown>; ttl_seconds?: number }): Promise<VerificationTokenResult>;
  listInvites(): Promise<UserInvite[]>;
  revokeInvite(id: string): Promise<{ revoked: boolean; id: string }>;
  getSettings(): Promise<AuthSettings>;
  updateSettings(patch: Partial<Omit<AuthSettings, "update_time">>): Promise<AuthSettings>;
  listSuperusers(): Promise<Superuser[]>;
  createSuperuser(input: { email: string; password: string; display_name?: string }): Promise<Superuser>;
  deleteSuperuser(idOrPath: string): Promise<{ deleted: boolean; path: string }>;
  startOAuth(
    provider: string,
    opts?: { redirect_to?: string; invite_token?: string },
  ): Promise<{ provider_id: string; state: string; authorization_url: string; callback_url: string }>;
  oauthProviders: {
    list(): Promise<Record<string, unknown>[]>;
    upsert(input: {
      id: string;
      kind: "google" | "github" | "oidc";
      display_name?: string;
      client_id: string;
      client_secret?: string;
      auth_url?: string;
      token_url?: string;
      userinfo_url?: string;
      scopes?: string[];
      enabled?: boolean;
    }): Promise<Record<string, unknown>>;
    delete(id: string): Promise<{ deleted: boolean; id: string }>;
  };
  identities: {
    list(): Promise<Record<string, unknown>[]>;
    unlink(id: string): Promise<{ deleted: boolean; id: string }>;
  };
  startDeviceFlow(opts?: {
    client_id?: string;
    client_name?: string;
    scopes?: string[];
    scope?: string;
    ttl_seconds?: number;
  }): Promise<{
    device_code: string;
    user_code: string;
    verification_uri: string;
    verification_uri_complete: string;
    expires_in: number;
    interval: number;
  }>;
  pollDeviceToken(opts: {
    device_code: string;
    client_id?: string;
    interval?: number;
    timeoutMs?: number;
    signal?: AbortSignal;
  }): Promise<{
    access_token: string;
    token_type: string;
    expires_in: number;
    scope: string;
    client_id: string;
    is_agent: boolean;
  }>;
  getDeviceAuthorization(userCode: string): Promise<Record<string, unknown>>;
  approveDevice(
    userCode: string,
    opts?: { scopes?: string[]; ttl_seconds?: number; cel_constraint?: string },
  ): Promise<Record<string, unknown>>;
  denyDevice(userCode: string): Promise<{ denied: boolean; user_code: string }>;
}

export interface HomesteadClient<Schema extends Record<string, Resource> = Record<string, Resource>> {
  /** The hub's origin, e.g. http://localhost:8787. */
  hub: string;
  token(): string;
  /** Auth v2 (email/password, superusers, settings, invites) + OAuth 2.1 PKCE methods when configured. */
  auth: AuthApi;
  /** Built-in `users` collection + operator auth actions (`setPassword`, `revokeSessions`, `impersonate`). */
  users: {
    list(params?: ListParams): Promise<ListResult<AuthUser>>;
    get(idOrPath: string, options?: ExpandOptions): Promise<AuthUser>;
    create(body: Partial<AuthUser> & { display_name: string; password?: string }, options?: { id?: string }): Promise<AuthUser>;
    update(idOrPath: string, patch: Partial<AuthUser>, options?: { etag?: string }): Promise<AuthUser>;
    delete(idOrPath: string, options?: { etag?: string }): Promise<AuthUser>;
    setPassword(idOrPath: string, input: { password: string; revoke_sessions?: boolean }): Promise<{ updated: boolean; path: string }>;
    createPasswordResetToken(idOrPath: string, input?: { ttl_seconds?: number }): Promise<VerificationTokenResult>;
    revokeSessions(idOrPath: string): Promise<{ revoked: number; path: string }>;
    impersonate(idOrPath: string, input?: { ttl_seconds?: number }): Promise<AuthSessionResponse>;
  };
  me(): Promise<{ principal: string; role?: string; acting_for?: string; scopes?: string[] }>;
  /** Returns household info such as `display_name`. */
  info(): Promise<HomesteadInfo>;
  /** Returns live collection schemas visible in this Homestead. */
  types(): Promise<ListResult<CollectionSchema>>;
  /** Manage dynamic AEP collection schemas (`GET/POST /v1/types`, `GET/PATCH/DELETE /v1/types/{name}`). */
  schemas: {
    list(): Promise<ListResult<CollectionSchema>>;
    get(name: string): Promise<CollectionSchema>;
    create(spec: Partial<CollectionSchema> & { name: string; fields: FieldSchema[] }, options?: WaitOperationOptions): Promise<CollectionSchema | Operation<CollectionSchema>>;
    update(name: string, patch: Partial<CollectionSchema>, options?: WaitOperationOptions): Promise<CollectionSchema | Operation<CollectionSchema>>;
    delete(name: string, options?: { force?: boolean } & WaitOperationOptions): Promise<{ deleted: boolean; name: string } | Operation<{ deleted: boolean; name: string }>>;
  };
  /** Type guard distinguishing an AEP-151 Operation (`202 Accepted`) from an immediate resource. */
  isOperation<T = unknown>(val: unknown): val is Operation<T>;
  /** AEP-151 Long-Running Operations (`GET /v1/operations`, `POST /v1/operations/{id}:cancel`). */
  operations: {
    list(options?: { done?: boolean; max_page_size?: number; maxPageSize?: number }): Promise<Operation[]>;
    get<T = unknown>(path: string | Operation<T>): Promise<Operation<T>>;
    wait<T = unknown>(path: string | Operation<T>, options?: Omit<WaitOperationOptions, "wait">): Promise<Operation<T>>;
    cancel<T = unknown>(path: string | Operation<T>): Promise<Operation<T>>;
  };
  /** Human-in-the-loop Proposals (`GET/POST /v1/proposals`, `:approve`, `:reject`, `:requestChanges`, `:revise`, `:undo`). */
  proposals: {
    list(options?: {
      status?: Proposal["status"];
      can_decide?: boolean;
      canDecide?: boolean;
      max_page_size?: number;
      maxPageSize?: number;
    }): Promise<Proposal[]>;
    get(path: string | Proposal): Promise<ProposalDetail>;
    create(input: CreateProposalRequest, options?: WaitOperationOptions): Promise<Operation | Record<string, unknown>>;
    approve(path: string | Proposal, options?: ApproveProposalOptions): Promise<{ proposal: Proposal; operation: Operation }>;
    reject(path: string | Proposal, options?: { reason?: string }): Promise<{ proposal: Proposal; operation: Operation }>;
    requestChanges(path: string | Proposal, noteOrOptions: string | { note: string }): Promise<{ proposal: Proposal; operation: Operation }>;
    revise(path: string | Proposal, input: ReviseProposalInput): Promise<{ proposal: Proposal; operation: Operation }>;
    undo(path: string | Proposal): Promise<{ proposal: Proposal; undo: Record<string, unknown> }>;
  };
  /** Subject groups (`/v1/groups`). */
  groups: {
    list(): Promise<Group[]>;
    get(idOrPath: string): Promise<GroupDetail>;
    create(input: { id?: string; display_name: string; description?: string }): Promise<Group>;
    update(idOrPath: string, patch: { display_name?: string; description?: string }): Promise<Group>;
    delete(idOrPath: string): Promise<Record<string, unknown>>;
    listMembers(idOrPath: string): Promise<GroupMember[]>;
    addMember(idOrPath: string, input: { member: string; role?: "member" | "manager"; expire_time?: string }): Promise<GroupMember>;
    removeMember(idOrPath: string, member: string): Promise<Record<string, unknown>>;
  };
  /** Per-record, collection, and blob grants (`/v1/grants`). */
  grants: {
    list(options?: { subject?: string; resource?: string; effect?: GrantEffect }): Promise<Grant[]>;
    forRecord(recordPath: string): Promise<Grant[]>;
    create(input: CreateGrantInput): Promise<Grant>;
    delete(idOrPath: string): Promise<Record<string, unknown>>;
  };
  /** Token attenuation (`POST /v1/tokens:attenuate`). */
  tokens: {
    attenuate(options?: AttenuateTokenOptions): Promise<IssuedToken>;
  };
  /** Dry-run policy simulator (`POST /v1/policies:explain`). */
  policies: {
    explain(input: ExplainPolicyInput): Promise<PolicyExplainResult & { matched_hooks?: Record<string, unknown>[] }>;
  };
  /** Manage Pull Workers (`/v1/workers`). */
  workers: {
    list(): Promise<Record<string, unknown>[]>;
    get(idOrPath: string): Promise<Record<string, unknown>>;
    create(input?: { id?: string; display_name?: string; description?: string; metadata?: Record<string, unknown> }): Promise<{ worker: Record<string, unknown>; token: string }>;
    update(idOrPath: string, patch: { display_name?: string; description?: string; disabled?: boolean; metadata?: Record<string, unknown> }): Promise<Record<string, unknown>>;
    delete(idOrPath: string): Promise<{ deleted: boolean }>;
    rotateToken(idOrPath: string): Promise<{ worker: Record<string, unknown>; token: string }>;
  };
  /** Manage Lifecycle Hooks (`/v1/hooks`). */
  hooks: {
    list(options?: { collection?: string; event?: string }): Promise<Record<string, unknown>[]>;
    get(idOrPath: string): Promise<Record<string, unknown>>;
    create(input: Record<string, unknown>): Promise<Record<string, unknown>>;
    update(idOrPath: string, patch: Record<string, unknown>): Promise<Record<string, unknown>>;
    delete(idOrPath: string): Promise<{ deleted: boolean }>;
  };
  /** Manage and invoke Custom Actions (`/v1/actions`). */
  actions: {
    list(options?: { collection?: string }): Promise<Record<string, unknown>[]>;
    get(idOrPath: string): Promise<Record<string, unknown>>;
    create(input: Record<string, unknown>): Promise<Record<string, unknown>>;
    update(idOrPath: string, patch: Record<string, unknown>): Promise<Record<string, unknown>>;
    delete(idOrPath: string): Promise<{ deleted: boolean }>;
    invoke<R = Record<string, unknown>>(idOrPath: string, input?: Record<string, unknown>, options?: WaitOperationOptions): Promise<R | Operation<R>>;
  };
  /** Inspect and replay durable invocations (`/v1/invocations`). */
  invocations: {
    list(options?: { target_kind?: string; target_id?: string; worker_id?: string; collection?: string; status?: string; limit?: number }): Promise<Record<string, unknown>[]>;
    get(idOrPath: string): Promise<Record<string, unknown>>;
    replay(idOrPath: string): Promise<Record<string, unknown>>;
  };
  /** Creates an ergonomic Pull Worker runner for lifecycle hooks and custom actions. */
  worker(workerId: string, options?: {
    token?: string;
    waitMs?: number;
    maxItems?: number;
    concurrency?: number;
    leaseSeconds?: number;
    metadata?: Record<string, unknown>;
    onError?: (err: unknown) => void;
  }): {
    id: string;
    beforeCreate(collection: string, fn: (ctx: Record<string, unknown> & { hs: HomesteadClient | null; hb: HomesteadClient | null; heartbeat(secs?: number): Promise<unknown> }) => unknown): unknown;
    beforeUpdate(collection: string, fn: (ctx: Record<string, unknown> & { hs: HomesteadClient | null; hb: HomesteadClient | null; heartbeat(secs?: number): Promise<unknown> }) => unknown): unknown;
    beforeDelete(collection: string, fn: (ctx: Record<string, unknown> & { hs: HomesteadClient | null; hb: HomesteadClient | null; heartbeat(secs?: number): Promise<unknown> }) => unknown): unknown;
    afterCreate(collection: string, fn: (ctx: Record<string, unknown> & { hs: HomesteadClient | null; hb: HomesteadClient | null; heartbeat(secs?: number): Promise<unknown> }) => unknown): unknown;
    afterUpdate(collection: string, fn: (ctx: Record<string, unknown> & { hs: HomesteadClient | null; hb: HomesteadClient | null; heartbeat(secs?: number): Promise<unknown> }) => unknown): unknown;
    afterDelete(collection: string, fn: (ctx: Record<string, unknown> & { hs: HomesteadClient | null; hb: HomesteadClient | null; heartbeat(secs?: number): Promise<unknown> }) => unknown): unknown;
    onHook(event: string, collection: string, fn: (ctx: Record<string, unknown> & { hs: HomesteadClient | null; hb: HomesteadClient | null; heartbeat(secs?: number): Promise<unknown> }) => unknown): unknown;
    onAuthInviteCreated(fn: (ctx: Record<string, unknown> & { verification_token: string; token_id: string; email?: string | null; groups: string[]; metadata: Record<string, unknown>; expire_time: string; created_by: string; hs: HomesteadClient | null; hb: HomesteadClient | null; heartbeat(secs?: number): Promise<unknown> }) => unknown): unknown;
    onAuthPasswordResetRequested(fn: (ctx: Record<string, unknown> & { verification_token: string; token_id: string; email?: string | null; principal?: string | null; expire_time: string; hs: HomesteadClient | null; hb: HomesteadClient | null; heartbeat(secs?: number): Promise<unknown> }) => unknown): unknown;
    onAuthEmailVerificationRequested(fn: (ctx: Record<string, unknown> & { verification_token: string; token_id: string; email?: string | null; principal?: string | null; expire_time: string; hs: HomesteadClient | null; hb: HomesteadClient | null; heartbeat(secs?: number): Promise<unknown> }) => unknown): unknown;
    action(nameOrKey: string, fn: (ctx: Record<string, unknown> & { hs: HomesteadClient | null; hb: HomesteadClient | null; heartbeat(secs?: number): Promise<unknown> }) => unknown): unknown;
    pollOnce(options?: { waitMs?: number; maxItems?: number; leaseSeconds?: number }): Promise<Array<{ invocation_id: string; ok: boolean; error?: unknown; unhandled?: boolean }>>;
    start(): Promise<void>;
    stop(): void;
  };
  /** Returns the live AEP-compliant OpenAPI 3.1 document (`GET /v1/openapi.json`). */
  openapi(): Promise<Record<string, unknown>>;
  /** Global hybrid (FTS5 + semantic) search across permitted collections (`GET /v1/search`). */
  search(query: string, options?: SearchOptions): Promise<SearchHit[]>;
  /** Global hybrid search returning both `results` and `mode_used` (`GET /v1/search`). */
  searchDetailed(query: string, options?: SearchOptions): Promise<SearchResponse>;
  /** Rebuilds FTS5 and refreshes semantic embeddings (`POST /v1/search:reindex`, superuser only). */
  reindexSearch(options?: ReindexSearchOptions): Promise<ReindexSearchReport>;
  /** Returns a strongly-typed AEP collection handle (optionally scoped to a parent resource path). */
  collection<K extends keyof Schema & string>(name: K, options?: CollectionOptions): CollectionClient<Schema[K], `${K}/${string}`>;
  collection<T extends Resource = Resource>(name: string, options?: CollectionOptions): CollectionClient<T, string>;
  /** Fluent parent scope for nested collections, e.g. `hs.parent("projects/pr1").collection("tasks")`. */
  parent(parentPath: string): ParentScopeClient<Schema>;
  /** Polymorphic AEP-122 path shortcuts. */
  get<P extends string>(path: P): Promise<PathToRecord<Schema, P>>;
  get<P extends string>(path: P, options: ExpandOptions): Promise<ExpandedRecordResult<PathToRecord<Schema, P>>>;
  update<P extends string>(path: P, patch: Record<string, unknown>, options?: { etag?: string }): Promise<PathToRecord<Schema, P>>;
  mutate<P extends string>(
    path: P,
    updater: (current: PathToRecord<Schema, P>) => Record<string, unknown> | null | undefined | Promise<Record<string, unknown> | null | undefined>,
    options?: { maxRetries?: number },
  ): Promise<PathToRecord<Schema, P>>;
  delete<P extends string>(path: P, options?: { etag?: string; force?: boolean }): Promise<PathToRecord<Schema, P>>;
  undelete<P extends string>(path: P, options?: { etag?: string }): Promise<PathToRecord<Schema, P>>;
  revisions(path: string): Promise<ListResult<unknown>>;
  /** Offline cache & queued-mutation sync state. */
  offline: OfflineController;
  /** Runs a handler marked "from_pages" for the signed-in person. */
  /** The app's own small JSON state (up to 256 KB), shared across its pages. */
  state: {
    get(): Promise<Record<string, unknown>>;
    update(patch: Record<string, unknown>): Promise<Record<string, unknown>>;
  };
  records: Records<Promise<unknown>> & {
    listAll<T = Resource>(collection: string, options?: ListAllOptions<T>): Promise<T[]>;
    iterate<T = Resource>(collection: string, options?: ListAllOptions<T>): AsyncGenerator<T, void, unknown>;
    get<T = Resource>(path: string): Promise<T>;
    get<T = Resource>(path: string, options: ExpandOptions): Promise<ExpandedRecordResult<T>>;
    batchGet<T = Resource>(collection: string, paths: string[], options?: { parent?: string }): Promise<T[]>;
    batchGet<T = Resource>(collection: string, paths: string[], options: ExpandOptions & { parent?: string }): Promise<ListResult<T>>;
    mutate<T = Resource>(
      path: string,
      updater: (current: T) => Record<string, unknown> | null | undefined | Promise<Record<string, unknown> | null | undefined>,
      options?: { maxRetries?: number },
    ): Promise<T>;
    delete(path: string, options?: { etag?: string; force?: boolean }): Promise<Resource>;
    undelete(path: string, options?: { etag?: string }): Promise<Resource>;
    revisions(path: string): Promise<ListResult<unknown>>;
    /** Streams `/v1/changes:stream` (SSE) with automatic long-poll fallback for `collection` (or `"*"` / array). Returns `unsubscribe()`. */
    watch<T = Resource>(
      collection: string | string[],
      onChange: (change: ChangeEvent<T>) => void | Promise<void>,
      options?: WatchOptions<T>,
    ): () => void;
  };
  /** Cross-record links (`GET/POST/DELETE /v1/links`). */
  links: {
    list(path: string, options?: LinkListOptions): Promise<Link[]>;
    create(fromPath: string, relation: string, toPath: string, options?: WaitOperationOptions): Promise<Link | Operation<Link>>;
    delete(fromPath: string, relation: string, toPath: string, options?: WaitOperationOptions): Promise<{ deleted: boolean; from_path: string; relation: string; to_path: string } | Operation<{ deleted: boolean; from_path: string; relation: string; to_path: string }>>;
  };
  blobs: {
    get(path: BlobPath | string): Promise<Blob>;
    /** A URL for <img src>, signed with this client's token. Supports `{ variant, format }`. */
    url(path: BlobPath | string, options?: BlobUrlOptions): string;
    upload(file: File | globalThis.Blob, options?: { owner?: string }): Promise<Blob>;
    download(path: BlobPath | string, options?: BlobUrlOptions): Promise<globalThis.Blob>;
    downloadText(path: BlobPath | string): Promise<string>;
    /** Extracts safe PDF/text metadata and preview text for a stored blob. */
    inspect(path: BlobPath | string): Promise<Record<string, unknown>>;
    reprocess(path: BlobPath | string): Promise<Record<string, unknown>>;
    delete(path: BlobPath | string, options?: WaitOperationOptions): Promise<Record<string, unknown> | Operation<Record<string, unknown>>>;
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

export type PageClient<Schema extends Record<string, Resource> = Record<string, Resource>> = HomesteadClient<Schema>;

export interface CreateClientOptions {
  /**
   * Base URL of your Homestead hub, e.g. `http://localhost:8787` or `https://ellis.example.com`.
   * Optional in browsers hosted by Homestead (defaults to `hubOrigin(window.location)`).
   */
  url?: string;
  /** Static Bearer token or async token getter. */
  token?: string | (() => string | null | Promise<string | null>);
  /** Optional OAuth 2.1 + PKCE S256 browser/mobile sign-in controller. */
  auth?: OAuthOptions;
  /** Optional app ID when calling `state` / `surfaces`. */
  app?: string;
  /** Optional Location override used when resolving the default browser URL. */
  location?: Location;
  fetch?: typeof fetch;
  /** Enable offline cache & mutation queue (default false for standalone clients). */
  offline?: boolean;
  offlineStore?: unknown;
  offlineDbName?: string;
}

/** Creates an AEP-native Homestead client. Zero-config in hosted browser apps; pass `url` in Node/external apps. */
export function createClient<Schema extends Record<string, Resource> = Record<string, Resource>>(
  options?: CreateClientOptions,
): HomesteadClient<Schema>;

/** Signs a bundled app page in, redirecting through the hub if it needs a token. */
export function connect<Schema extends Record<string, Resource> = Record<string, Resource>>(options?: {
  token?: string;
  fetch?: typeof fetch;
  location?: Location;
  storage?: Storage | null;
  history?: History;
  nav?: boolean;
  offline?: boolean;
  offlineStore?: unknown;
}): Promise<PageClient<Schema>>;

export const cel: {
  field<V = unknown>(path: string): CelField<V>;
  proxy<T = Record<string, unknown>>(): CelBuilder<T>;
  timestamp(value: Date | string): CelTimestamp;
  has(field: string | CelField<unknown>): CelExpr;
  in(value: string | number | boolean | CelTimestamp, field: string | CelField<unknown>): CelExpr;
  expr(raw: string): CelExpr;
  and(...exprs: (CelExpr | string)[]): CelExpr;
  or(...exprs: (CelExpr | string)[]): CelExpr;
  not(expr: CelExpr | string): CelExpr;
};

/** Evaluates a Homestead AEP-160 CEL filter string against an in-memory record. */
export function evaluateCel(filter: string | CelExpr, record: Record<string, unknown>): boolean;

export function createMemoryOfflineStore(): unknown;

/** Type guard for AEP-151 Long-Running Operations returned on `202 Accepted`. */
export function isOperation<T = unknown>(val: unknown): val is Operation<T>;

export function hubOrigin(location?: Location): string;

// ---- Shares ----------------------------------------------------------------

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

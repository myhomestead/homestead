// Typed runtime bridge to /_homestead/sdk.js served by the hub on every app origin.
// Marked as external in vite.examples.config.ts so the browser loads the live hub SDK.

// @ts-expect-error Runtime module served by the Homestead hub at /_homestead/sdk.js
import * as rawSdk from "/_homestead/sdk.js";

export type HomesteadRecord<T = Record<string, any>> = {
  path: string;
  id?: string;
  collection?: string;
  owner?: string;
  revision?: number;
  create_time?: string;
  update_time?: string;
  delete_time?: string | null;
  etag?: string;
  ext?: Record<string, any>;
  data?: T;
  [key: string]: any;
} & T;

export interface HomesteadWatchChange<T = Record<string, any>> {
  op?: string;
  path: string;
  collection?: string;
  record?: HomesteadRecord<T>;
}

export interface HomesteadAiCapabilities {
  available: boolean;
  tiers?: Record<string, boolean>;
  provider?: string;
  [key: string]: any;
}

export interface HomesteadOfflineStatus {
  online: boolean;
  pending: number;
  syncing: boolean;
  lastSyncTime: string | null;
  conflicts: Array<{
    id: number;
    status: number;
    message: string;
    failed_at: string;
  }>;
}

export interface HomesteadClient {
  hub?: string;
  token?: () => string;
  me?: () => Promise<any>;
  info?: () => Promise<{ display_name?: string; emblem?: string; accent_color?: string; ai?: { enabled?: boolean }; [key: string]: any }>;
  types?: () => Promise<any>;
  offline?: {
    status(): HomesteadOfflineStatus;
    subscribe(listener: (status: HomesteadOfflineStatus) => void): () => void;
    sync(): Promise<{ synced: number; remaining: number; conflicts: any[] }>;
    pending(): Promise<any[]>;
    isPending(path: string): boolean;
    clearCache(opts?: { includePending?: boolean }): Promise<void>;
    discardConflict(id: number): Promise<void>;
  };
  homestead?: {
    get(): Promise<{ display_name?: string; emblem?: string; accent_color?: string; ai?: { enabled?: boolean } }>;
  };
  state: {
    get(): Promise<Record<string, any>>;
    update(patch: Record<string, any>): Promise<Record<string, any>>;
  };
  records: {
    list<T = Record<string, any>>(
      collection: string,
      opts?: {
        filter?: string;
        order_by?: string;
        orderBy?: string;
        max_page_size?: number;
        maxPageSize?: number;
        page_token?: string;
        pageToken?: string;
        show_deleted?: boolean;
        showDeleted?: boolean;
      },
    ): Promise<{ results: HomesteadRecord<T>[]; next_page_token?: string }>;
    listAll<T = Record<string, any>>(
      collection: string,
      opts?: {
        filter?: string;
        order_by?: string;
        orderBy?: string;
        show_deleted?: boolean;
        showDeleted?: boolean;
        limit?: number;
      },
    ): Promise<HomesteadRecord<T>[]>;
    get<T = Record<string, any>>(path: string): Promise<HomesteadRecord<T>>;
    create<T = Record<string, any>>(
      collection: string,
      data: Partial<T> & Record<string, any>,
      opts?: { id?: string } | string,
    ): Promise<HomesteadRecord<T>>;
    update<T = Record<string, any>>(
      path: string,
      patch: Partial<T> & Record<string, any>,
      opts?: { etag?: string },
    ): Promise<HomesteadRecord<T>>;
    delete(path: string, opts?: { etag?: string }): Promise<void>;
    undelete<T = Record<string, any>>(path: string): Promise<HomesteadRecord<T>>;
    revisions?(path: string): Promise<any>;
    watch<T = Record<string, any>>(
      collection: string,
      onChange: (change: HomesteadWatchChange<T>) => void | Promise<void>,
      opts?: { onError?: (err: any) => void; wait?: number; since?: string; initialBackoffMs?: number; maxBackoffMs?: number },
    ): () => void;
    watch(
      opts: { collections?: string[]; onChange: (ev: any) => void; onError?: (err: any) => void },
    ): () => void;
  };
  blobs: {
    get?(path: string): Promise<any>;
    upload(file: File | Blob, opts?: { filename?: string; contentType?: string; owner?: string }): Promise<{ path: string; id?: string; content_type?: string; size_bytes?: number }>;
    url(pathOrId: string): string;
    downloadUrl?(pathOrId: string): string;
    download(pathOrId: string): Promise<Blob>;
    downloadText?(pathOrId: string): Promise<string>;
    delete?(pathOrId: string): Promise<void>;
  };
  links?: {
    create(from: string, kind: string, to: string, data?: Record<string, any>): Promise<any>;
    list(opts?: { from?: string; to?: string; kind?: string }): Promise<{ results: any[] }>;
    delete(id: string): Promise<void>;
  };
  runHandler?<T = any>(handlerId: string, input?: Record<string, any>): Promise<T>;
  handlers: {
    run<T = any>(handlerId: string, input?: Record<string, any>): Promise<T>;
    invoke?<T = any>(handlerId: string, input?: Record<string, any>): Promise<T>;
  };
  surfaces: {
    publish(surface: any, opts?: Record<string, any>): Promise<any>;
    get?(share: string): Promise<any>;
  };
  ai: {
    capabilities(): Promise<HomesteadAiCapabilities>;
    available(): Promise<boolean>;
    generate<T = any>(req?: Record<string, any>): Promise<{ data: T; text?: string; tier?: string; provider_kind?: string; usage?: any }>;
    extract<T = any>(req?: Record<string, any>): Promise<{ data: T; tier?: string; provider_kind?: string; usage?: any }>;
    classify?(req?: { text: string; labels: string[]; context?: string; tier?: string }): Promise<{ label: string; confidence: number }>;
    stream?(req: Record<string, any>, onDelta?: (delta: { text: string }) => void, opts?: { signal?: AbortSignal }): Promise<any>;
    status?(): Promise<{ enabled: boolean; provider?: string }>;
  };
  share?: {
    id: string;
    content(): Promise<any>;
    respond(response: any): Promise<any>;
  } | null;
}

export async function connectHomestead(): Promise<HomesteadClient> {
  if (typeof rawSdk.connect === "function") {
    return rawSdk.connect();
  }
  if (rawSdk.default && typeof rawSdk.default.connect === "function") {
    return rawSdk.default.connect();
  }
  throw new Error("Homestead SDK unavailable");
}

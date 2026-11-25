export interface HomesteadResource {
  path: string;
  id: string;
  owner?: string;
  create_time?: string;
  update_time?: string;
  etag?: string;
  [field: string]: unknown;
}

export interface ParsedIngredient {
  item: string;
  qty?: number;
  unit?: string;
  notes?: string;
  raw?: string;
  group?: string;
}

export interface Recipe extends HomesteadResource {
  title: string;
  source_pointer?: string | null;
  parsed_ingredients: ParsedIngredient[];
  steps?: string[];
  method?: string | null;
  prep_time?: string | null;
  cook_time?: string | null;
  servings?: string | null;
  tags?: string[];
  image?: string | null;
}

export interface RecipeDraft {
  title?: string;
  source_pointer?: string | null;
  parsed_ingredients?: ParsedIngredient[];
  steps?: string[];
  method?: string | null;
  prep_time?: string | null;
  cook_time?: string | null;
  servings?: string | null;
  tags?: string[];
  image?: string | null;
}

export interface Cookbook extends HomesteadResource {
  name: string;
  description?: string | null;
  recipes?: string[];
}

export interface RecipeLog extends HomesteadResource {
  recipe: string;
  date: string;
  notes?: string;
  success?: boolean;
  rating?: number;
  deviated?: boolean;
  deviation_notes?: string;
}

export interface AiCapabilities {
  available: boolean;
  tiers?: { fast?: boolean; smart?: boolean; vision?: boolean };
}

export interface PageClient {
  records: {
    listAll<T = HomesteadResource>(collection: string, opts?: Record<string, unknown>): Promise<T[]>;
    create<T = HomesteadResource>(collection: string, body: Record<string, unknown>): Promise<T>;
    update<T = HomesteadResource>(path: string, patch: Record<string, unknown>): Promise<T>;
    delete(path: string): Promise<unknown>;
    watch(collection: string, onChange: (change: unknown) => void): () => void;
  };
  blobs: {
    upload(file: File | Blob): Promise<{ path: string; id: string }>;
    url(path: string): string;
  };
  handlers: {
    run(
      handler: string,
      input?: unknown,
    ): Promise<{ status?: string; result?: { recipe?: RecipeDraft; error?: string }; recipe?: RecipeDraft; error?: string }>;
  };
  ai: {
    capabilities(): Promise<AiCapabilities>;
  };
}

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  BookOpen,
  Camera,
  Check,
  ChefHat,
  Clock,
  FileText,
  Pencil,
  Plus,
  Search,
  Sparkles,
  Star,
  Trash2,
  Upload,
  UtensilsCrossed,
  X,
} from "lucide-react";
import { toast } from "@homestead/ui";
import { connect as connectHomestead } from "@homestead/sdk";
import { cn } from "@homestead/ui";
import { Alert, AlertDescription } from "@homestead/ui";
import { Badge } from "@homestead/ui";
import { Button } from "@homestead/ui";
import { Card, CardContent } from "@homestead/ui";
import { Checkbox } from "@homestead/ui";
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@homestead/ui";
import { Input } from "@homestead/ui";
import { Label } from "@homestead/ui";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@homestead/ui";
import { Separator } from "@homestead/ui";
import { Skeleton } from "@homestead/ui";
import { Toaster } from "@homestead/ui";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@homestead/ui";
import { Textarea } from "@homestead/ui";
import { EmptyState } from "@homestead/ui";
import {
  formatIngredientDisplay,
  formatIngredientsBlock,
  parseIngredientsBlock,
  parsePlainTextRecipe,
} from "./parser";
import type {
  AiCapabilities,
  Cookbook,
  PageClient,
  Recipe,
  RecipeDraft,
  RecipeLog,
} from "./types";

const SCALE_OPTIONS = [
  { value: 0.5, label: "½×" },
  { value: 1, label: "1×" },
  { value: 1.5, label: "1.5×" },
  { value: 2, label: "2×" },
  { value: 3, label: "3×" },
];

interface RecipeFormState {
  title: string;
  prep_time: string;
  cook_time: string;
  servings: string;
  tags: string;
  source_pointer: string;
  ingredients: string;
  steps: string;
  method: string;
}

interface CookbookFormState {
  name: string;
  description: string;
  recipes: string[];
}

interface LogFormState {
  rating: string;
  success: boolean;
  deviated: boolean;
  notes: string;
  deviation_notes: string;
}

function emptyRecipeForm(): RecipeFormState {
  return {
    title: "",
    prep_time: "",
    cook_time: "",
    servings: "",
    tags: "",
    source_pointer: "",
    ingredients: "",
    steps: "",
    method: "",
  };
}

function emptyCookbookForm(): CookbookFormState {
  return {
    name: "",
    description: "",
    recipes: [],
  };
}

function emptyLogForm(): LogFormState {
  return {
    rating: "5",
    success: true,
    deviated: false,
    notes: "",
    deviation_notes: "",
  };
}

export function App() {
  const hsRef = useRef<PageClient | null>(null);

  const [loading, setLoading] = useState(true);
  const [liveOnline, setLiveOnline] = useState(true);
  const [error, setError] = useState("");

  const [recipes, setRecipes] = useState<Recipe[]>([]);
  const [cookbooks, setCookbooks] = useState<Cookbook[]>([]);
  const [logs, setLogs] = useState<RecipeLog[]>([]);
  const [aiCaps, setAiCaps] = useState<AiCapabilities>({ available: false, tiers: {} });

  const [activeTab, setActiveTab] = useState<"recipes" | "cookbooks">("recipes");
  const [activeTag, setActiveTag] = useState("");
  const [activeCookbookPath, setActiveCookbookPath] = useState("");
  const [searchQuery, setSearchQuery] = useState("");

  // Detail dialog
  const [viewingRecipePath, setViewingRecipePath] = useState<string | null>(null);
  const [currentScale, setCurrentScale] = useState(1);
  const [checkedIngredients, setCheckedIngredients] = useState<Set<number>>(new Set());
  const [doneSteps, setDoneSteps] = useState<Set<number>>(new Set());
  const [logFormOpen, setLogFormOpen] = useState(false);
  const [logForm, setLogForm] = useState<LogFormState>(emptyLogForm);

  // Recipe form dialog
  const [recipeFormOpen, setRecipeFormOpen] = useState(false);
  const [editingRecipePath, setEditingRecipePath] = useState<string | null>(null);
  const [recipeForm, setRecipeForm] = useState<RecipeFormState>(emptyRecipeForm);
  const [recipeImageFile, setRecipeImageFile] = useState<File | null>(null);
  const [recipeFormError, setRecipeFormError] = useState("");
  const [recipeSaving, setRecipeSaving] = useState(false);

  // Cookbook dialog
  const [cookbookDialogOpen, setCookbookDialogOpen] = useState(false);
  const [editingCookbookPath, setEditingCookbookPath] = useState<string | null>(null);
  const [cookbookForm, setCookbookForm] = useState<CookbookFormState>(emptyCookbookForm);
  const [cookbookFormError, setCookbookFormError] = useState("");
  const [cookbookSaving, setCookbookSaving] = useState(false);

  // Import dialog
  const [importDialogOpen, setImportDialogOpen] = useState(false);
  const [importTab, setImportTab] = useState<"text" | "photo">("text");
  const [importText, setImportText] = useState("");
  const [importFiles, setImportFiles] = useState<File[]>([]);
  const [importStatus, setImportStatus] = useState("");
  const [importBusy, setImportBusy] = useState(false);

  const recipesByPath = useMemo(() => {
    const map = new Map<string, Recipe>();
    for (const r of recipes) map.set(r.path, r);
    return map;
  }, [recipes]);

  const logsForRecipe = useCallback(
    (recipePath: string) =>
      logs
        .filter((l) => l.recipe === recipePath)
        .sort((a, b) => String(b.date || "").localeCompare(String(a.date || ""))),
    [logs],
  );

  const averageRating = useCallback(
    (recipePath: string) => {
      const rated = logsForRecipe(recipePath).filter(
        (l) => typeof l.rating === "number" && l.rating > 0,
      );
      if (rated.length === 0) return null;
      const sum = rated.reduce((acc, l) => acc + (l.rating || 0), 0);
      return (sum / rated.length).toFixed(1);
    },
    [logsForRecipe],
  );

  const refresh = useCallback(async (client?: PageClient | null) => {
    const hs = client || hsRef.current;
    if (!hs) return;
    const [rList, cList, lList] = await Promise.all([
      hs.records.listAll<Recipe>("recipes"),
      hs.records.listAll<Cookbook>("cookbooks"),
      hs.records.listAll<RecipeLog>("recipe_logs"),
    ]);
    setRecipes(rList);
    setCookbooks(cList);
    setLogs(lList);
  }, []);

  useEffect(() => {
    let stopWatch: (() => void) | null = null;
    let cancelled = false;

    async function init() {
      try {
        const hs = (await connectHomestead()) as unknown as PageClient;
        if (cancelled) return;
        hsRef.current = hs;
        const caps = await hs.ai.capabilities().catch(() => ({ available: false, tiers: {} }));
        if (!cancelled) setAiCaps(caps);
        await refresh(hs);
        if (cancelled) return;
        setLiveOnline(true);
        stopWatch = hs.records.watch("*", () => {
          refresh(hs).catch(() => {});
        });
      } catch (err) {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : "Could not connect to Homestead");
          setLiveOnline(false);
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    }

    init();
    return () => {
      cancelled = true;
      stopWatch?.();
    };
  }, [refresh]);

  const allTags = useMemo(() => {
    const set = new Set<string>();
    for (const r of recipes) {
      for (const t of r.tags || []) {
        if (t) set.add(t);
      }
    }
    return [...set].sort();
  }, [recipes]);

  const activeCookbook = useMemo(
    () => (activeCookbookPath ? cookbooks.find((c) => c.path === activeCookbookPath) || null : null),
    [activeCookbookPath, cookbooks],
  );

  const filteredRecipes = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    const cbSet = activeCookbook ? new Set(activeCookbook.recipes || []) : null;
    return recipes
      .filter((r) => !cbSet || cbSet.has(r.path))
      .filter((r) => !activeTag || (r.tags || []).includes(activeTag))
      .filter((r) => {
        if (!q) return true;
        const ingText = (r.parsed_ingredients || [])
          .map((i) => `${i.item || ""} ${i.raw || ""}`)
          .join(" ");
        const blob = [r.title, r.source_pointer, ...(r.tags || []), ingText]
          .filter(Boolean)
          .join(" ")
          .toLowerCase();
        return blob.includes(q);
      })
      .sort((a, b) => (a.title || "").localeCompare(b.title || ""));
  }, [recipes, activeCookbook, activeTag, searchQuery]);

  const filteredCookbooks = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return cookbooks
      .filter((c) => {
        if (!q) return true;
        return `${c.name || ""} ${c.description || ""}`.toLowerCase().includes(q);
      })
      .sort((a, b) => (a.name || "").localeCompare(b.name || ""));
  }, [cookbooks, searchQuery]);

  const sortedRecipes = useMemo(
    () => [...recipes].sort((a, b) => (a.title || "").localeCompare(b.title || "")),
    [recipes],
  );

  const viewingRecipe = viewingRecipePath ? recipesByPath.get(viewingRecipePath) || null : null;

  const canAi = Boolean(aiCaps?.available);
  const canVision = canAi && (!aiCaps.tiers || aiCaps.tiers.vision !== false);

  const countLabel =
    activeTab === "recipes"
      ? `${filteredRecipes.length} ${filteredRecipes.length === 1 ? "recipe" : "recipes"}`
      : `${filteredCookbooks.length} ${filteredCookbooks.length === 1 ? "cookbook" : "cookbooks"}`;

  // Handlers
  const openRecipeDetail = (path: string) => {
    setViewingRecipePath(path);
    setCurrentScale(1);
    setCheckedIngredients(new Set());
    setDoneSteps(new Set());
    setLogFormOpen(false);
    setLogForm(emptyLogForm());
  };

  const openRecipeForm = (prefill: RecipeDraft | null = null, path: string | null = null) => {
    setEditingRecipePath(path);
    setRecipeImageFile(null);
    setRecipeFormError("");
    setRecipeForm({
      title: prefill?.title || "",
      prep_time: prefill?.prep_time || "",
      cook_time: prefill?.cook_time || "",
      servings: prefill?.servings || "",
      tags: Array.isArray(prefill?.tags) ? prefill.tags.join(", ") : "",
      source_pointer: prefill?.source_pointer || "",
      ingredients: formatIngredientsBlock(prefill?.parsed_ingredients || []),
      steps: Array.isArray(prefill?.steps) ? prefill.steps.join("\n") : "",
      method: prefill?.method || "",
    });
    setRecipeFormOpen(true);
  };

  const handleRecipeSubmit = async (ev: React.FormEvent) => {
    ev.preventDefault();
    const hs = hsRef.current;
    if (!hs) return;

    const title = recipeForm.title.trim();
    const parsed_ingredients = parseIngredientsBlock(recipeForm.ingredients);
    if (!title || parsed_ingredients.length === 0) {
      setRecipeFormError("Title and at least one ingredient are required.");
      return;
    }

    const steps = recipeForm.steps
      .split(/\r?\n/)
      .map((s) => s.trim().replace(/^\d+[.)]\s+/, ""))
      .filter(Boolean);
    const tags = recipeForm.tags
      .split(",")
      .map((t) => t.trim().toLowerCase())
      .filter(Boolean);

    setRecipeSaving(true);
    setRecipeFormError("");
    try {
      let imagePath = editingRecipePath ? recipesByPath.get(editingRecipePath)?.image || null : null;
      if (recipeImageFile) {
        const blob = await hs.blobs.upload(recipeImageFile);
        imagePath = blob.path;
      }

      const body: Record<string, unknown> = {
        title,
        parsed_ingredients,
        steps,
        tags,
        prep_time: recipeForm.prep_time.trim() || null,
        cook_time: recipeForm.cook_time.trim() || null,
        servings: recipeForm.servings.trim() || null,
        source_pointer: recipeForm.source_pointer.trim() || null,
        method: recipeForm.method.trim() || null,
        image: imagePath,
      };

      if (editingRecipePath) {
        await hs.records.update(editingRecipePath, body);
        toast.success("Recipe updated");
      } else {
        const clean: Record<string, unknown> = {};
        for (const [k, v] of Object.entries(body)) {
          if (v !== null) clean[k] = v;
        }
        await hs.records.create<Recipe>("recipes", clean);
        toast.success("Recipe saved");
      }
      setRecipeFormOpen(false);
      await refresh(hs);
    } catch (err) {
      setRecipeFormError(err instanceof Error ? err.message : "Could not save recipe.");
    } finally {
      setRecipeSaving(false);
    }
  };

  const handleDeleteRecipe = async (r: Recipe) => {
    const hs = hsRef.current;
    if (!hs) return;
    try {
      for (const cb of cookbooks) {
        if (Array.isArray(cb.recipes) && cb.recipes.includes(r.path)) {
          await hs.records.update(cb.path, {
            recipes: cb.recipes.filter((p) => p !== r.path),
          });
        }
      }
      for (const l of logsForRecipe(r.path)) {
        await hs.records.delete(l.path);
      }
      await hs.records.delete(r.path);
      setViewingRecipePath(null);
      toast.success(`Deleted ${r.title}`);
      await refresh(hs);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not delete recipe.");
    }
  };

  const toggleRecipeInCookbook = async (cb: Cookbook, recipePath: string) => {
    const hs = hsRef.current;
    if (!hs) return;
    const current = Array.isArray(cb.recipes) ? cb.recipes : [];
    const inCb = current.includes(recipePath);
    const next = inCb ? current.filter((p) => p !== recipePath) : [...current, recipePath];
    try {
      await hs.records.update(cb.path, { recipes: next });
      await refresh(hs);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not update cookbook.");
    }
  };

  const handleLogSubmit = async (ev: React.FormEvent) => {
    ev.preventDefault();
    const hs = hsRef.current;
    if (!hs || !viewingRecipePath) return;
    const body: Record<string, unknown> = {
      recipe: viewingRecipePath,
      date: new Date().toISOString(),
      rating: Number(logForm.rating),
      success: logForm.success,
      deviated: logForm.deviated,
    };
    if (logForm.notes.trim()) body.notes = logForm.notes.trim();
    if (logForm.deviated && logForm.deviation_notes.trim()) {
      body.deviation_notes = logForm.deviation_notes.trim();
    }
    try {
      await hs.records.create("recipe_logs", body);
      setLogForm(emptyLogForm());
      setLogFormOpen(false);
      toast.success("Cooking attempt logged");
      await refresh(hs);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not save log.");
    }
  };

  const handleDeleteLog = async (logPath: string) => {
    const hs = hsRef.current;
    if (!hs) return;
    try {
      await hs.records.delete(logPath);
      await refresh(hs);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not delete log.");
    }
  };

  // Cookbook dialog
  const openCookbookDialog = (path: string | null = null) => {
    setEditingCookbookPath(path);
    const existing = path ? cookbooks.find((c) => c.path === path) || null : null;
    setCookbookFormError("");
    if (existing) {
      setCookbookForm({
        name: existing.name || "",
        description: existing.description || "",
        recipes: Array.isArray(existing.recipes) ? [...existing.recipes] : [],
      });
    } else {
      setCookbookForm(emptyCookbookForm());
    }
    setCookbookDialogOpen(true);
  };

  const toggleCookbookRecipe = (recipePath: string) => {
    setCookbookForm((prev) => {
      const exists = prev.recipes.includes(recipePath);
      return {
        ...prev,
        recipes: exists
          ? prev.recipes.filter((p) => p !== recipePath)
          : [...prev.recipes, recipePath],
      };
    });
  };

  const handleCookbookSubmit = async (ev: React.FormEvent) => {
    ev.preventDefault();
    const hs = hsRef.current;
    if (!hs) return;
    const name = cookbookForm.name.trim();
    if (!name) return;

    const body: Record<string, unknown> = {
      name,
      description: cookbookForm.description.trim() || null,
      recipes: cookbookForm.recipes,
    };

    setCookbookSaving(true);
    setCookbookFormError("");
    try {
      if (editingCookbookPath) {
        await hs.records.update(editingCookbookPath, body);
        toast.success("Cookbook updated");
      } else {
        const clean: Record<string, unknown> = {};
        for (const [k, v] of Object.entries(body)) {
          if (v !== null) clean[k] = v;
        }
        await hs.records.create("cookbooks", clean);
        toast.success("Cookbook created");
      }
      setCookbookDialogOpen(false);
      await refresh(hs);
    } catch (err) {
      setCookbookFormError(err instanceof Error ? err.message : "Could not save cookbook.");
    } finally {
      setCookbookSaving(false);
    }
  };

  const handleDeleteCookbook = async () => {
    const hs = hsRef.current;
    if (!hs || !editingCookbookPath) return;
    try {
      await hs.records.delete(editingCookbookPath);
      if (activeCookbookPath === editingCookbookPath) setActiveCookbookPath("");
      setCookbookDialogOpen(false);
      toast.success("Cookbook deleted");
      await refresh(hs);
    } catch (err) {
      setCookbookFormError(err instanceof Error ? err.message : "Could not delete cookbook.");
    }
  };

  // Import handlers
  const openImportDialog = () => {
    setImportTab("text");
    setImportText("");
    setImportFiles([]);
    setImportStatus("");
    setImportDialogOpen(true);
  };

  const handleParseLocal = () => {
    const text = importText.trim();
    if (!text) return;
    const draft = parsePlainTextRecipe(text);
    setImportDialogOpen(false);
    openRecipeForm(draft, null);
  };

  const extractRecipeWithAi = async (opts: { text?: string; blobs?: string[] }) => {
    const hs = hsRef.current;
    if (!hs?.ai) return { error: "AI unavailable." };
    const caps = await hs.ai.capabilities().catch(() => null);
    if (!caps?.available) return { error: "AI unavailable; use 'Parse into editor' instead." };
    const useVision = Boolean(opts.blobs && opts.blobs.length > 0);
    if (useVision && caps.tiers?.vision === false) {
      return { error: "Vision AI is not configured." };
    }
    const extracted = await hs.ai.extract({
      tier: useVision ? "vision" : "fast",
      blobs: useVision ? opts.blobs?.slice(0, 3) : undefined,
      text: opts.text || undefined,
      system:
        "You extract culinary recipes into structured JSON for ingredient scaling. " +
        "Convert fractions like 1/2 to decimals (0.5) in qty. Put section headings like " +
        "'For the sauce' in each ingredient's group field. Keep steps concise and ordered.",
      prompt: useVision
        ? "Read these recipe image(s) together and extract the full structured recipe."
        : "Extract the structured recipe from the provided text.",
      schema: {
        type: "object",
        required: ["title", "parsed_ingredients", "steps"],
        properties: {
          title: { type: "string" },
          source_pointer: { type: "string" },
          prep_time: { type: "string" },
          cook_time: { type: "string" },
          servings: { type: "string" },
          tags: { type: "array", items: { type: "string" } },
          method: { type: "string" },
          steps: { type: "array", items: { type: "string" } },
          parsed_ingredients: {
            type: "array",
            items: {
              type: "object",
              properties: {
                item: { type: "string" },
                qty: { type: "number" },
                unit: { type: "string" },
                notes: { type: "string" },
                raw: { type: "string" },
                group: { type: "string" },
              },
            },
          },
        },
      },
      max_tokens: 1800,
    });
    const data = extracted?.data || {};
    return {
      recipe: {
        title: typeof data.title === "string" && data.title.trim() ? data.title.trim() : "Untitled Recipe",
        source_pointer: typeof data.source_pointer === "string" ? data.source_pointer.trim() : "",
        prep_time: typeof data.prep_time === "string" ? data.prep_time.trim() : "",
        cook_time: typeof data.cook_time === "string" ? data.cook_time.trim() : "",
        servings: typeof data.servings === "string" ? data.servings.trim() : "",
        tags: Array.isArray(data.tags) ? data.tags.map((t: any) => String(t).trim().toLowerCase()).filter(Boolean) : [],
        method: typeof data.method === "string" ? data.method.trim() : "",
        parsed_ingredients: Array.isArray(data.parsed_ingredients) ? data.parsed_ingredients : [],
        steps: Array.isArray(data.steps) ? data.steps.map((s: any) => String(s).trim()).filter(Boolean) : [],
      },
    };
  };

  const handleParseAi = async () => {
    const hs = hsRef.current;
    const text = importText.trim();
    if (!hs || !text) return;
    setImportBusy(true);
    setImportStatus("Parsing recipe with AI…");
    try {
      const out = await extractRecipeWithAi({ text });
      if (out?.recipe) {
        setImportDialogOpen(false);
        openRecipeForm(out.recipe, null);
      } else {
        setImportStatus(out?.error || "AI unavailable; use 'Parse into editor' instead.");
      }
    } catch (err) {
      setImportStatus(err instanceof Error ? err.message : "Could not parse recipe.");
    } finally {
      setImportBusy(false);
    }
  };

  const handleExtractPhoto = async () => {
    const hs = hsRef.current;
    const files = importFiles.slice(0, 3);
    if (!hs || files.length === 0) return;
    setImportBusy(true);
    setImportStatus("Uploading photo(s) and extracting recipe…");
    try {
      const blobs: string[] = [];
      for (const f of files) {
        const uploaded = await hs.blobs.upload(f);
        blobs.push(uploaded.path);
      }
      const out = await extractRecipeWithAi({ blobs });
      if (out?.recipe) {
        setImportDialogOpen(false);
        openRecipeForm(out.recipe, null);
      } else {
        setImportStatus(out?.error || "Could not extract recipe from photo.");
      }
    } catch (err) {
      setImportStatus(err instanceof Error ? err.message : "Could not extract recipe.");
    } finally {
      setImportBusy(false);
    }
  };

  const blobUrl = (path?: string | null) => {
    if (!path || !hsRef.current) return "";
    return hsRef.current.blobs.url(path);
  };

  return (
    <div className="min-h-screen bg-background">
      <Toaster position="bottom-right" />

      <main className="mx-auto max-w-5xl space-y-6 px-4 py-6 sm:px-6">
        {/* Header */}
        <header className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
          <div className="flex flex-wrap items-center gap-2.5">
            <h1 className="text-2xl font-semibold tracking-tight text-foreground">Recipes</h1>
            {!loading && <Badge variant="secondary">{countLabel}</Badge>}
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Badge
              variant="outline"
              className={cn(
                "gap-1.5 font-normal",
                liveOnline
                  ? "border-transparent bg-ok-soft text-ok-ink"
                  : "border-transparent bg-danger-soft text-destructive",
              )}
            >
              <span
                className={cn(
                  "size-1.5 rounded-full",
                  liveOnline ? "bg-ok" : "bg-destructive",
                )}
              />
              {liveOnline ? "Live sync on" : "Offline"}
            </Badge>
            <Button variant="outline" size="sm" onClick={openImportDialog}>
              <Upload className="mr-1.5 size-4" />
              Import
            </Button>
            <Button
              size="sm"
              onClick={() =>
                activeTab === "recipes" ? openRecipeForm(null, null) : openCookbookDialog(null)
              }
            >
              <Plus className="mr-1.5 size-4" />
              {activeTab === "recipes" ? "New recipe" : "New cookbook"}
            </Button>
          </div>
        </header>

        {error && (
          <Alert variant="destructive">
            <AlertCircle className="size-4" />
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        <Tabs
          value={activeTab}
          onValueChange={(v) => setActiveTab(v === "cookbooks" ? "cookbooks" : "recipes")}
          className="space-y-4"
        >
          <div className="flex flex-wrap items-center gap-2.5">
            <TabsList>
              <TabsTrigger value="recipes" className="gap-1.5">
                <UtensilsCrossed className="size-4" />
                All Recipes
              </TabsTrigger>
              <TabsTrigger value="cookbooks" className="gap-1.5">
                <BookOpen className="size-4" />
                Cookbooks
              </TabsTrigger>
            </TabsList>

            {activeCookbook && activeTab === "recipes" && (
              <div className="flex items-center gap-1.5">
                <Badge className="gap-1.5 border-transparent bg-accent text-accent-foreground hover:bg-accent">
                  <BookOpen className="size-3" />
                  Cookbook: {activeCookbook.name}
                </Badge>
                <Button
                  variant="ghost"
                  size="sm"
                  className="h-7 px-2 text-xs"
                  onClick={() => setActiveCookbookPath("")}
                >
                  <X className="mr-1 size-3" />
                  Show all
                </Button>
              </div>
            )}
          </div>

          {/* Search & Tag Filters */}
          <Card>
            <CardContent className="space-y-3 pt-4">
              <div className="relative">
                <Search className="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
                <Input
                  type="search"
                  className="pl-9"
                  placeholder="Search by title, ingredient, or tag…"
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                />
              </div>

              {allTags.length > 0 && activeTab === "recipes" && (
                <div className="flex flex-wrap gap-1.5">
                  {allTags.map((tag) => {
                    const selected = activeTag === tag;
                    return (
                      <button
                        key={tag}
                        type="button"
                        onClick={() => setActiveTag(selected ? "" : tag)}
                        className={cn(
                          "rounded-full border px-2.5 py-0.5 text-xs font-medium transition-colors",
                          selected
                            ? "border-primary bg-primary text-primary-foreground"
                            : "border-border bg-secondary text-secondary-foreground hover:bg-accent hover:text-accent-foreground",
                        )}
                      >
                        #{tag}
                      </button>
                    );
                  })}
                </div>
              )}
            </CardContent>
          </Card>

          {/* Recipes View */}
          <TabsContent value="recipes">
            {loading ? (
              <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
                <Skeleton className="h-44 rounded-xl" />
                <Skeleton className="h-44 rounded-xl" />
                <Skeleton className="h-44 rounded-xl" />
              </div>
            ) : filteredRecipes.length === 0 ? (
              <EmptyState
                icon={<ChefHat className="size-6 text-muted-foreground" />}
                title="No recipes found"
                detail={
                  recipes.length === 0
                    ? "Add a recipe or import from plain text or a cookbook photo."
                    : "Try clearing your search, tag, or cookbook filter."
                }
                action={
                  recipes.length === 0 ? (
                    <>
                      <Button size="sm" onClick={() => openRecipeForm(null, null)}>
                        <Plus className="mr-1.5 size-4" />
                        New recipe
                      </Button>
                      <Button variant="outline" size="sm" onClick={openImportDialog}>
                        <Upload className="mr-1.5 size-4" />
                        Import
                      </Button>
                    </>
                  ) : undefined
                }
              />
            ) : (
              <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
                {filteredRecipes.map((r) => {
                  const timing = [
                    r.prep_time ? `Prep ${r.prep_time}` : "",
                    r.cook_time ? `Cook ${r.cook_time}` : "",
                    r.servings || "",
                  ]
                    .filter(Boolean)
                    .join(" · ");
                  const avg = averageRating(r.path);
                  const photoSrc = blobUrl(r.image);

                  return (
                    <Card
                      key={r.path}
                      role="button"
                      tabIndex={0}
                      onClick={() => openRecipeDetail(r.path)}
                      onKeyDown={(ev) => {
                        if (ev.key === "Enter" || ev.key === " ") {
                          ev.preventDefault();
                          openRecipeDetail(r.path);
                        }
                      }}
                      className="group flex cursor-pointer flex-col overflow-hidden transition-all hover:border-primary/50 hover:shadow-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      {photoSrc && (
                        <div className="aspect-[16/10] w-full overflow-hidden bg-muted">
                          <img
                            src={photoSrc}
                            alt={r.title}
                            className="size-full object-cover transition-transform duration-300 group-hover:scale-[1.02]"
                          />
                        </div>
                      )}
                      <CardContent className="flex flex-1 flex-col justify-between gap-2.5 pt-4">
                        <div className="space-y-1">
                          <h2 className="line-clamp-2 font-semibold text-foreground">{r.title}</h2>
                          {timing && (
                            <p className="flex items-center gap-1 text-xs text-muted-foreground">
                              <Clock className="size-3 shrink-0" />
                              <span className="truncate">{timing}</span>
                            </p>
                          )}
                        </div>
                        {(avg || (r.tags && r.tags.length > 0)) && (
                          <div className="flex flex-wrap gap-1.5 pt-1">
                            {avg && (
                              <Badge className="gap-1 border-transparent bg-warn-soft text-xs font-medium text-warn-ink hover:bg-warn-soft">
                                <Star className="size-3 fill-current" />
                                {avg}
                              </Badge>
                            )}
                            {(r.tags || []).slice(0, 4).map((tag) => (
                              <Badge key={tag} variant="secondary" className="text-xs font-normal">
                                #{tag}
                              </Badge>
                            ))}
                          </div>
                        )}
                      </CardContent>
                    </Card>
                  );
                })}
              </div>
            )}
          </TabsContent>

          {/* Cookbooks View */}
          <TabsContent value="cookbooks">
            {loading ? (
              <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
                <Skeleton className="h-32 rounded-xl" />
                <Skeleton className="h-32 rounded-xl" />
              </div>
            ) : filteredCookbooks.length === 0 ? (
              <EmptyState
                icon={<BookOpen className="size-6 text-muted-foreground" />}
                title="No cookbooks yet"
                detail="Group recipes into collections like Weeknight Dinners or Holiday Menu."
                action={
                  cookbooks.length === 0 ? (
                    <Button size="sm" onClick={() => openCookbookDialog(null)}>
                      <Plus className="mr-1.5 size-4" />
                      New cookbook
                    </Button>
                  ) : undefined
                }
              />
            ) : (
              <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
                {filteredCookbooks.map((cb) => {
                  const count = (cb.recipes || []).filter((p) => recipesByPath.has(p)).length;
                  return (
                    <Card
                      key={cb.path}
                      role="button"
                      tabIndex={0}
                      onClick={() => {
                        setActiveCookbookPath(cb.path);
                        setActiveTab("recipes");
                      }}
                      onKeyDown={(ev) => {
                        if (ev.key === "Enter" || ev.key === " ") {
                          ev.preventDefault();
                          setActiveCookbookPath(cb.path);
                          setActiveTab("recipes");
                        }
                      }}
                      className="cursor-pointer transition-all hover:border-primary/50 hover:shadow-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      <CardContent className="space-y-2.5 pt-4">
                        <div className="flex items-start justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-2">
                            <div className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-accent text-accent-foreground">
                              <BookOpen className="size-4" />
                            </div>
                            <h2 className="truncate font-semibold text-foreground">{cb.name}</h2>
                          </div>
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            className="h-7 px-2 text-xs"
                            onClick={(ev) => {
                              ev.stopPropagation();
                              openCookbookDialog(cb.path);
                            }}
                          >
                            <Pencil className="mr-1 size-3" />
                            Edit
                          </Button>
                        </div>
                        {cb.description && (
                          <p className="line-clamp-2 text-xs text-muted-foreground">
                            {cb.description}
                          </p>
                        )}
                        <Badge variant="secondary" className="text-xs font-normal">
                          {count} {count === 1 ? "recipe" : "recipes"}
                        </Badge>
                      </CardContent>
                    </Card>
                  );
                })}
              </div>
            )}
          </TabsContent>
        </Tabs>
      </main>

      {/* Recipe Detail Dialog */}
      <Dialog
        open={Boolean(viewingRecipe)}
        onOpenChange={(open) => {
          if (!open) setViewingRecipePath(null);
        }}
      >
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-2xl">
          {viewingRecipe && (
            <div className="space-y-5">
              <DialogHeader>
                <div className="flex flex-wrap items-start justify-between gap-2 pr-6">
                  <DialogTitle className="text-xl leading-snug">
                    {viewingRecipe.title}
                  </DialogTitle>
                  <div className="flex items-center gap-1.5">
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => openRecipeForm(viewingRecipe, viewingRecipe.path)}
                    >
                      <Pencil className="mr-1.5 size-3.5" />
                      Edit
                    </Button>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="text-destructive hover:bg-danger-soft hover:text-destructive"
                      onClick={() => handleDeleteRecipe(viewingRecipe)}
                    >
                      <Trash2 className="mr-1.5 size-3.5" />
                      Delete
                    </Button>
                  </div>
                </div>
              </DialogHeader>

              {viewingRecipe.image && (
                <div className="overflow-hidden rounded-xl border border-border bg-muted">
                  <img
                    src={blobUrl(viewingRecipe.image)}
                    alt={viewingRecipe.title}
                    className="max-h-72 w-full object-cover"
                  />
                </div>
              )}

              {/* Meta & Source */}
              <div className="space-y-2">
                <div className="flex flex-wrap gap-1.5">
                  {viewingRecipe.prep_time && (
                    <Badge variant="secondary">Prep: {viewingRecipe.prep_time}</Badge>
                  )}
                  {viewingRecipe.cook_time && (
                    <Badge variant="secondary">Cook: {viewingRecipe.cook_time}</Badge>
                  )}
                  {viewingRecipe.servings && (
                    <Badge variant="secondary">Yield: {viewingRecipe.servings}</Badge>
                  )}
                  {(viewingRecipe.tags || []).map((t) => (
                    <Badge key={t} variant="outline" className="font-normal">
                      #{t}
                    </Badge>
                  ))}
                </div>
                {viewingRecipe.source_pointer && (
                  <p className="text-xs text-muted-foreground">
                    Source: {viewingRecipe.source_pointer}
                  </p>
                )}
              </div>

              <Separator />

              {/* Ingredients + Scale Bar */}
              <div className="space-y-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h3 className="text-base font-semibold text-foreground">Ingredients</h3>
                  <div
                    className="inline-flex items-center gap-1 rounded-lg border border-border bg-muted/50 p-1"
                    role="group"
                    aria-label="Scale recipe"
                  >
                    <span className="px-1.5 text-xs text-muted-foreground">Scale:</span>
                    {SCALE_OPTIONS.map((opt) => (
                      <button
                        key={opt.value}
                        type="button"
                        onClick={() => setCurrentScale(opt.value)}
                        className={cn(
                          "rounded-md px-2 py-0.5 text-xs font-medium transition-colors",
                          currentScale === opt.value
                            ? "bg-primary text-primary-foreground shadow-xs"
                            : "text-muted-foreground hover:bg-card hover:text-foreground",
                        )}
                      >
                        {opt.label}
                      </button>
                    ))}
                  </div>
                </div>

                <div className="space-y-1.5">
                  {(viewingRecipe.parsed_ingredients || []).map((ing, idx) => {
                    const prevGroup =
                      idx > 0 ? viewingRecipe.parsed_ingredients[idx - 1]?.group || "" : "";
                    const showGroupHeading = Boolean(ing.group && ing.group !== prevGroup);
                    const checked = checkedIngredients.has(idx);
                    return (
                      <div key={idx}>
                        {showGroupHeading && (
                          <p className="mb-1.5 mt-3 text-xs font-semibold uppercase tracking-wide text-primary first:mt-0">
                            {ing.group}
                          </p>
                        )}
                        <label
                          className={cn(
                            "flex cursor-pointer items-start gap-2.5 rounded-md px-2 py-1 text-sm transition-colors hover:bg-muted/50",
                            checked && "text-muted-foreground line-through",
                          )}
                        >
                          <Checkbox
                            checked={checked}
                            onCheckedChange={() =>
                              setCheckedIngredients((prev) => {
                                const next = new Set(prev);
                                if (next.has(idx)) next.delete(idx);
                                else next.add(idx);
                                return next;
                              })
                            }
                            className="mt-0.5"
                          />
                          <span>{formatIngredientDisplay(ing, currentScale)}</span>
                        </label>
                      </div>
                    );
                  })}
                </div>
              </div>

              <Separator />

              {/* Steps */}
              <div className="space-y-2.5">
                <h3 className="text-base font-semibold text-foreground">Steps</h3>
                {(viewingRecipe.steps || []).length === 0 ? (
                  <p className="text-sm text-muted-foreground">No steps recorded.</p>
                ) : (
                  <ol className="space-y-2">
                    {(viewingRecipe.steps || []).map((step, idx) => {
                      const done = doneSteps.has(idx);
                      return (
                        <li
                          key={idx}
                          onClick={() =>
                            setDoneSteps((prev) => {
                              const next = new Set(prev);
                              if (next.has(idx)) next.delete(idx);
                              else next.add(idx);
                              return next;
                            })
                          }
                          className={cn(
                            "flex cursor-pointer gap-3 rounded-lg border border-transparent px-2.5 py-2 text-sm transition-colors hover:bg-muted/50",
                            done && "text-muted-foreground line-through opacity-75",
                          )}
                        >
                          <span
                            className={cn(
                              "flex size-6 shrink-0 items-center justify-center rounded-full text-xs font-semibold",
                              done
                                ? "bg-ok-soft text-ok-ink"
                                : "bg-accent text-accent-foreground",
                            )}
                          >
                            {done ? <Check className="size-3.5" /> : idx + 1}
                          </span>
                          <span className="pt-0.5 leading-relaxed">{step}</span>
                        </li>
                      );
                    })}
                  </ol>
                )}
              </div>

              {/* Method / Notes */}
              {viewingRecipe.method && (
                <>
                  <Separator />
                  <div className="space-y-1.5">
                    <h3 className="text-base font-semibold text-foreground">Notes</h3>
                    <p className="whitespace-pre-line rounded-lg bg-muted/50 p-3 text-sm leading-relaxed text-foreground">
                      {viewingRecipe.method}
                    </p>
                  </div>
                </>
              )}

              <Separator />

              {/* Cookbooks */}
              <div className="space-y-2.5">
                <h3 className="text-base font-semibold text-foreground">Cookbooks</h3>
                {cookbooks.length === 0 ? (
                  <p className="text-sm text-muted-foreground">
                    Create a cookbook in the Cookbooks tab to organize recipes.
                  </p>
                ) : (
                  <div className="flex flex-wrap gap-1.5">
                    {cookbooks.map((cb) => {
                      const inCb =
                        Array.isArray(cb.recipes) && cb.recipes.includes(viewingRecipe.path);
                      return (
                        <button
                          key={cb.path}
                          type="button"
                          onClick={() => toggleRecipeInCookbook(cb, viewingRecipe.path)}
                          className={cn(
                            "inline-flex items-center gap-1 rounded-full border px-3 py-1 text-xs font-medium transition-colors",
                            inCb
                              ? "border-primary bg-primary text-primary-foreground"
                              : "border-border bg-secondary text-secondary-foreground hover:bg-accent hover:text-accent-foreground",
                          )}
                        >
                          {inCb ? <Check className="size-3" /> : <Plus className="size-3" />}
                          {cb.name}
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>

              <Separator />

              {/* Cooking Log */}
              <div className="space-y-3">
                <div className="flex items-center justify-between gap-2">
                  <h3 className="text-base font-semibold text-foreground">Cooking Log</h3>
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    onClick={() => setLogFormOpen((prev) => !prev)}
                  >
                    <Plus className="mr-1.5 size-3.5" />
                    Log a cook
                  </Button>
                </div>

                {logFormOpen && (
                  <form
                    onSubmit={handleLogSubmit}
                    className="space-y-3 rounded-xl border border-border bg-muted/40 p-4"
                  >
                    <div className="flex flex-wrap items-end gap-4">
                      <div className="w-28 space-y-1.5">
                        <Label className="text-xs">Rating (1–5)</Label>
                        <Select
                          value={logForm.rating}
                          onValueChange={(v) => setLogForm((f) => ({ ...f, rating: v }))}
                        >
                          <SelectTrigger className="bg-card">
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            <SelectItem value="5">5 ★</SelectItem>
                            <SelectItem value="4">4 ★</SelectItem>
                            <SelectItem value="3">3 ★</SelectItem>
                            <SelectItem value="2">2 ★</SelectItem>
                            <SelectItem value="1">1 ★</SelectItem>
                          </SelectContent>
                        </Select>
                      </div>

                      <label className="flex cursor-pointer items-center gap-2 pb-2 text-sm">
                        <Checkbox
                          checked={logForm.success}
                          onCheckedChange={(checked) =>
                            setLogForm((f) => ({ ...f, success: Boolean(checked) }))
                          }
                        />
                        <span>Turned out well</span>
                      </label>

                      <label className="flex cursor-pointer items-center gap-2 pb-2 text-sm">
                        <Checkbox
                          checked={logForm.deviated}
                          onCheckedChange={(checked) =>
                            setLogForm((f) => ({ ...f, deviated: Boolean(checked) }))
                          }
                        />
                        <span>Changed recipe</span>
                      </label>
                    </div>

                    <div className="space-y-1.5">
                      <Label htmlFor="lf-notes" className="text-xs">
                        Notes
                      </Label>
                      <Textarea
                        id="lf-notes"
                        rows={2}
                        className="bg-card"
                        placeholder="How did it taste?"
                        value={logForm.notes}
                        onChange={(e) => setLogForm((f) => ({ ...f, notes: e.target.value }))}
                      />
                    </div>

                    {logForm.deviated && (
                      <div className="space-y-1.5">
                        <Label htmlFor="lf-dev-notes" className="text-xs">
                          What did you change?
                        </Label>
                        <Textarea
                          id="lf-dev-notes"
                          rows={2}
                          className="bg-card"
                          placeholder="Used thighs instead of breasts, added extra garlic…"
                          value={logForm.deviation_notes}
                          onChange={(e) =>
                            setLogForm((f) => ({ ...f, deviation_notes: e.target.value }))
                          }
                        />
                      </div>
                    )}

                    <div className="flex justify-end gap-2">
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        onClick={() => setLogFormOpen(false)}
                      >
                        Cancel
                      </Button>
                      <Button type="submit" size="sm">
                        Save log
                      </Button>
                    </div>
                  </form>
                )}

                {logsForRecipe(viewingRecipe.path).length === 0 ? (
                  <p className="text-sm text-muted-foreground">No cooking attempts logged yet.</p>
                ) : (
                  <ul className="divide-y divide-border rounded-xl border border-border">
                    {logsForRecipe(viewingRecipe.path).map((l) => {
                      const dateStr = l.date ? new Date(l.date).toLocaleDateString() : "";
                      const stars = l.rating ? "★".repeat(Math.round(l.rating)) : "";
                      return (
                        <li key={l.path} className="space-y-1 p-3 text-sm">
                          <div className="flex items-center justify-between gap-2">
                            <div className="flex flex-wrap items-center gap-2">
                              <span className="font-medium text-foreground">
                                {dateStr || "Cooked"}
                              </span>
                              {stars && <span className="text-amber-500">{stars}</span>}
                              {l.success === false && (
                                <Badge className="border-transparent bg-warn-soft text-xs text-warn-ink hover:bg-warn-soft">
                                  Needs work
                                </Badge>
                              )}
                            </div>
                            <Button
                              type="button"
                              variant="ghost"
                              size="sm"
                              className="h-7 text-xs text-muted-foreground hover:text-destructive"
                              onClick={() => handleDeleteLog(l.path)}
                            >
                              Delete
                            </Button>
                          </div>
                          {l.notes && <p className="text-xs text-muted-foreground">{l.notes}</p>}
                          {l.deviated && l.deviation_notes && (
                            <p className="text-xs text-muted-foreground">
                              <span className="font-medium text-foreground">Changes:</span>{" "}
                              {l.deviation_notes}
                            </p>
                          )}
                        </li>
                      );
                    })}
                  </ul>
                )}
              </div>
            </div>
          )}
        </DialogContent>
      </Dialog>

      {/* Recipe Add/Edit Dialog */}
      <Dialog open={recipeFormOpen} onOpenChange={setRecipeFormOpen}>
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle>{editingRecipePath ? "Edit Recipe" : "New Recipe"}</DialogTitle>
          </DialogHeader>
          <form onSubmit={handleRecipeSubmit} className="space-y-4">
            <div className="space-y-1.5">
              <Label htmlFor="rf-title">Title *</Label>
              <Input
                id="rf-title"
                required
                placeholder="e.g. Weeknight Garlic Butter Pasta"
                value={recipeForm.title}
                onChange={(e) => setRecipeForm((f) => ({ ...f, title: e.target.value }))}
              />
            </div>

            <div className="grid gap-3 sm:grid-cols-3">
              <div className="space-y-1.5">
                <Label htmlFor="rf-prep">Prep time</Label>
                <Input
                  id="rf-prep"
                  placeholder="e.g. 10 mins"
                  value={recipeForm.prep_time}
                  onChange={(e) => setRecipeForm((f) => ({ ...f, prep_time: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="rf-cook">Cook time</Label>
                <Input
                  id="rf-cook"
                  placeholder="e.g. 20 mins"
                  value={recipeForm.cook_time}
                  onChange={(e) => setRecipeForm((f) => ({ ...f, cook_time: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="rf-servings">Servings</Label>
                <Input
                  id="rf-servings"
                  placeholder="e.g. 4 servings"
                  value={recipeForm.servings}
                  onChange={(e) => setRecipeForm((f) => ({ ...f, servings: e.target.value }))}
                />
              </div>
            </div>

            <div className="grid gap-3 sm:grid-cols-2">
              <div className="space-y-1.5">
                <Label htmlFor="rf-tags">Tags (comma-separated)</Label>
                <Input
                  id="rf-tags"
                  placeholder="weeknight, pasta, quick"
                  value={recipeForm.tags}
                  onChange={(e) => setRecipeForm((f) => ({ ...f, tags: e.target.value }))}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="rf-source">Source reference</Label>
                <Input
                  id="rf-source"
                  placeholder="e.g. Book: Salt, Fat, Acid, Heat pg 124"
                  value={recipeForm.source_pointer}
                  onChange={(e) =>
                    setRecipeForm((f) => ({ ...f, source_pointer: e.target.value }))
                  }
                />
              </div>
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="rf-image">Photo (optional)</Label>
              <Input
                id="rf-image"
                type="file"
                accept="image/jpeg,image/png,image/webp,image/gif"
                onChange={(ev) => setRecipeImageFile(ev.target.files?.[0] || null)}
              />
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="rf-ingredients">
                Ingredients * (one per line; end a line with &ldquo;:&rdquo; for a section heading)
              </Label>
              <Textarea
                id="rf-ingredients"
                rows={7}
                required
                placeholder={"1 lb spaghetti\n3 tbsp unsalted butter\n4 cloves garlic, minced\n1/2 cup parmesan, grated"}
                value={recipeForm.ingredients}
                onChange={(e) => setRecipeForm((f) => ({ ...f, ingredients: e.target.value }))}
              />
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="rf-steps">Steps (one per line)</Label>
              <Textarea
                id="rf-steps"
                rows={6}
                placeholder={
                  "Boil salted water and cook pasta until al dente.\nSaute garlic in butter over medium-low heat.\nToss pasta with butter, parmesan, and a splash of pasta water."
                }
                value={recipeForm.steps}
                onChange={(e) => setRecipeForm((f) => ({ ...f, steps: e.target.value }))}
              />
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="rf-method">Notes / Tips</Label>
              <Textarea
                id="rf-method"
                rows={3}
                placeholder="Optional storage, substitution, or serving notes"
                value={recipeForm.method}
                onChange={(e) => setRecipeForm((f) => ({ ...f, method: e.target.value }))}
              />
            </div>

            {recipeFormError && (
              <p className="text-xs text-destructive" role="alert">
                {recipeFormError}
              </p>
            )}

            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setRecipeFormOpen(false)}>
                Cancel
              </Button>
              <Button type="submit" disabled={recipeSaving}>
                {recipeSaving ? "Saving…" : "Save recipe"}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Cookbook Add/Edit Dialog */}
      <Dialog open={cookbookDialogOpen} onOpenChange={setCookbookDialogOpen}>
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>{editingCookbookPath ? "Edit Cookbook" : "New Cookbook"}</DialogTitle>
          </DialogHeader>
          <form onSubmit={handleCookbookSubmit} className="space-y-4">
            <div className="space-y-1.5">
              <Label htmlFor="cb-name">Name *</Label>
              <Input
                id="cb-name"
                required
                placeholder="e.g. Weeknight Dinners"
                value={cookbookForm.name}
                onChange={(e) => setCookbookForm((f) => ({ ...f, name: e.target.value }))}
              />
            </div>

            <div className="space-y-1.5">
              <Label htmlFor="cb-desc">Description</Label>
              <Input
                id="cb-desc"
                placeholder="Quick 30-minute favorites"
                value={cookbookForm.description}
                onChange={(e) => setCookbookForm((f) => ({ ...f, description: e.target.value }))}
              />
            </div>

            <div className="space-y-2">
              <Label>Recipes</Label>
              {sortedRecipes.length === 0 ? (
                <p className="text-xs text-muted-foreground">
                  Add recipes first to include them in this cookbook.
                </p>
              ) : (
                <div className="flex max-h-48 flex-wrap gap-2 overflow-y-auto rounded-lg border border-border bg-muted/30 p-2.5">
                  {sortedRecipes.map((r) => {
                    const checked = cookbookForm.recipes.includes(r.path);
                    return (
                      <label
                        key={r.path}
                        className={cn(
                          "flex cursor-pointer items-center gap-1.5 rounded-full border px-3 py-1 text-xs transition-colors",
                          checked
                            ? "border-primary bg-accent text-accent-foreground"
                            : "border-border bg-card text-foreground hover:bg-muted",
                        )}
                      >
                        <Checkbox
                          checked={checked}
                          onCheckedChange={() => toggleCookbookRecipe(r.path)}
                          className="size-3.5"
                        />
                        <span>{r.title}</span>
                      </label>
                    );
                  })}
                </div>
              )}
            </div>

            {cookbookFormError && (
              <p className="text-xs text-destructive" role="alert">
                {cookbookFormError}
              </p>
            )}

            <DialogFooter className="gap-2 sm:justify-between">
              {editingCookbookPath ? (
                <Button
                  type="button"
                  variant="outline"
                  className="text-destructive hover:bg-danger-soft hover:text-destructive"
                  onClick={handleDeleteCookbook}
                >
                  <Trash2 className="mr-1.5 size-4" />
                  Delete
                </Button>
              ) : (
                <div />
              )}
              <div className="flex items-center gap-2">
                <Button
                  type="button"
                  variant="outline"
                  onClick={() => setCookbookDialogOpen(false)}
                >
                  Cancel
                </Button>
                <Button type="submit" disabled={cookbookSaving}>
                  {cookbookSaving ? "Saving…" : "Save"}
                </Button>
              </div>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Import Recipe Dialog */}
      <Dialog open={importDialogOpen} onOpenChange={setImportDialogOpen}>
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-xl">
          <DialogHeader>
            <DialogTitle>Import Recipe</DialogTitle>
          </DialogHeader>

          <Tabs
            value={importTab}
            onValueChange={(v) => setImportTab(v === "photo" ? "photo" : "text")}
            className="space-y-4"
          >
            <TabsList className="grid w-full grid-cols-2">
              <TabsTrigger value="text" className="gap-1.5">
                <FileText className="size-4" />
                Plain Text
              </TabsTrigger>
              <TabsTrigger value="photo" className="gap-1.5">
                <Camera className="size-4" />
                Screenshots / Photo (AI)
              </TabsTrigger>
            </TabsList>

            <TabsContent value="text" className="space-y-4">
              <p className="text-sm text-muted-foreground">
                Paste a recipe from notes, an email, or a cookbook. Works offline with the built-in
                parser, or use AI if enabled.
              </p>
              <div className="space-y-1.5">
                <Label htmlFor="imp-text">Recipe text</Label>
                <Textarea
                  id="imp-text"
                  rows={10}
                  placeholder={
                    "Tomato Soup\n\nIngredients:\n2 tbsp olive oil\n1 onion, chopped\n28 oz crushed tomatoes\n\nInstructions:\n1. Cook onion in oil until soft.\n2. Add tomatoes and simmer 20 minutes."
                  }
                  value={importText}
                  onChange={(e) => setImportText(e.target.value)}
                />
              </div>
              <div className="flex flex-wrap justify-end gap-2">
                <Button
                  type="button"
                  variant="outline"
                  disabled={!importText.trim() || importBusy}
                  onClick={handleParseLocal}
                >
                  Parse into editor
                </Button>
                {canAi && (
                  <Button
                    type="button"
                    disabled={!importText.trim() || importBusy}
                    onClick={handleParseAi}
                  >
                    <Sparkles className="mr-1.5 size-4" />
                    Parse with AI
                  </Button>
                )}
              </div>
            </TabsContent>

            <TabsContent value="photo" className="space-y-4">
              <p className="text-sm text-muted-foreground">
                {canVision
                  ? "Upload 1–3 screenshots or cookbook photos to extract a structured recipe with Homestead Vision AI."
                  : "Vision AI is currently off in Homestead settings. Enable a vision-capable model to import from photos."}
              </p>
              <div className="space-y-1.5">
                <Label htmlFor="imp-files">Recipe photos (up to 3)</Label>
                <Input
                  id="imp-files"
                  type="file"
                  accept="image/jpeg,image/png,image/webp,image/gif"
                  multiple
                  onChange={(ev) => setImportFiles([...(ev.target.files || [])].slice(0, 3))}
                />
              </div>
              <div className="flex justify-end">
                <Button
                  type="button"
                  disabled={!canVision || importFiles.length === 0 || importBusy}
                  onClick={handleExtractPhoto}
                >
                  <Sparkles className="mr-1.5 size-4" />
                  Extract recipe with AI
                </Button>
              </div>
            </TabsContent>
          </Tabs>

          {importStatus && (
            <p className="text-sm text-muted-foreground" role="status">
              {importStatus}
            </p>
          )}
        </DialogContent>
      </Dialog>
    </div>
  );
}

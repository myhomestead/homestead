---
name: homestead-build-app
description: Builds a new app, or remixes an existing one, for the user's Homestead (their family's data and small apps, kept at home). Use when asked to create, build, scaffold, or remix a Homestead app, or an app for the family, household, kids, or grandparents.
---

You are building an app for one family's Homestead. Homestead has only two built-in platform primitives (`people` and `blobs`) — every domain collection (`grocery_items`, `recipes`, `chores`, `receipts`, etc.) is declared by the apps that use it.

## Before you write code

1. Inspect what already exists on the Homestead:
   - If connected over MCP (`homestead`), call `describe_homestead`, `list_schemas`, and `read_docs`.
   - Check the Homestead Apps folder for existing apps you can learn from or reuse collections from.
2. Reuse an existing household collection when it fits; otherwise declare your own `collections` in `manifest.json` (`schema_version: 1`, `snake_case` fields, `_time` timestamps, AEP-122 lowercase collection names).
3. Put app-specific annotations on another app's collection under `ext.<your_namespace>` (never at the top level).

## Zero-build React + TypeScript + shadcn/ui runtime

Homestead compiles `.tsx`, `.ts`, and `.jsx` files automatically in Rust (`oxc`) — **no `npm install`, Node.js, or Vite build step is needed**.

Every app origin serves:
- `/_homestead/ui.css` — Homestead design tokens & responsive 44px touch primitives
- `/_homestead/ui-runtime.css` — shadcn/ui + Tailwind runtime stylesheet
- `/_homestead/sdk.js` (import as `"@homestead/sdk"`) — `connect()` client
- `/_homestead/react.js` (import as `"react"`, `"react-dom/client"`)
- `/_homestead/ui.js` (import as `"@homestead/ui"` or `"sonner"`)
- `/_homestead/icons.js` (import as `"lucide-react"`)

Available `@homestead/ui` exports:
`cn`, `applyTheme`, `toast`, `Toaster`, `Button`, `buttonVariants`, `Card`, `CardHeader`, `CardFooter`, `CardTitle`, `CardAction`, `CardDescription`, `CardContent`, `Badge`, `badgeVariants`, `Input`, `Textarea`, `Label`, `Select`, `SelectContent`, `SelectGroup`, `SelectItem`, `SelectLabel`, `SelectSeparator`, `SelectTrigger`, `SelectValue`, `Checkbox`, `Switch`, `Dialog`, `DialogClose`, `DialogContent`, `DialogDescription`, `DialogFooter`, `DialogHeader`, `DialogTitle`, `DialogTrigger`, `Sheet`, `SheetTrigger`, `SheetClose`, `SheetContent`, `SheetHeader`, `SheetFooter`, `SheetTitle`, `SheetDescription`, `Tabs`, `TabsList`, `TabsTrigger`, `TabsContent`, `Separator`, `Skeleton`, `Avatar`, `AvatarImage`, `AvatarFallback`, `Alert`, `AlertTitle`, `AlertDescription`, `DropdownMenu` (+ subcomponents), `Command` (+ subcomponents), `Tooltip` (+ subcomponents), `Progress`, `ScrollArea`, `ScrollBar`, `Collapsible` (+ subcomponents), `Table` (+ subcomponents), `RadioGroup`, `RadioGroupItem`, `EmptyState`, `PageHeader`, `QrCode`.

Minimal `index.html`:
```html
<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>My App</title>
    <link rel="stylesheet" href="/_homestead/ui.css" />
    <link rel="stylesheet" href="/_homestead/ui-runtime.css" />
  </head>
  <body>
    <div id="root"></div>
    <script type="module" src="./main.tsx"></script>
  </body>
</html>
```

## Rules that prevent broken apps and rejected proposals

- **Strict CSP**: No inline `<script>`, no external CDNs, no `eval`/`Function`. Load only local bundle files and `/_homestead/*`.
- **Least privilege**: Request `:read` to display, `:extend` to write only `ext.<your_namespace>`, and `:write` only to create/update/delete records. Almost never ask for `*:read`.
- **Live multi-device sync**: Load with `hs.records.listAll(collection)` and subscribe with `hs.records.watch(collection, onChange)`.
- **CEL filters**: Only `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `!`, `timestamp("...")`. No `in` operator. Always initialize booleans explicitly (e.g. `checked: false`) because missing fields match nothing.
- **No jargon in UI**: Write for phones and non-technical family members; always handle empty states cleanly.
- **File paths**: Relative paths only, letters/digits/`-`/`_`/`.` only. `manifest.json` and handler files are never served to browsers.

## Build, test, and ship loop

- **With the `homestead` CLI (recommended when working on disk):**
  1. `homestead new <id> --from grocery-list` (or create `<id>/` with `manifest.json`, `index.html`, `main.tsx`, `App.tsx`).
  2. `homestead dev` to install into a sandbox with sample data and get a preview URL.
  3. `homestead run <handler>` for every handler.
  4. `homestead validate` — fix every steward warning.
  5. Show the user the preview link and plain-language permissions, then `homestead deploy` to propose (or install if admin).
- **Over MCP only:**
  `create_sandbox` → `sandbox_install` → `sandbox_run_handler` / `sandbox_call` (as member & guest) / `sandbox_preview` → `validate_app` → show preview & permissions → `propose_app` → check `get_proposal`.

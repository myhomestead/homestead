# Building a Homestead app: the agent's guide

You're building an app for a family's Homestead: their data, kept at home,
with small apps they asked for. Work in a sandbox with sample data, verify
every handler and page, and show the person a preview before deploying.

The full reference is `docs/apps.md` (MCP: `read_docs` with
`topic: "reference"`). This guide is the short version: how to work, the
patterns that fit most requests, and the rules that keep apps clean and safe.

## How to work

1. **Understand the request in the family's terms.** Who uses it (parents,
   kids, grandparents far away)? On what (phones, mostly)? What should
   happen without anyone opening it? Ask one question if the answer changes
   the design; otherwise pick the simplest reading and say so.
2. **Inspect what's already on the Homestead.** Call `describe_homestead` and
   `list_schemas` to see the collections already registered (`people` is the
   only built-in record collection; all domain collections are defined by apps)
   and installed apps.
   - **Reuse an existing collection** whenever it fits, so the family and other
     apps share one source of truth.
   - **Declare your own `collections`** in `manifest.json` (`schema_version: 1`)
     whenever the app needs a new domain concept (like `grocery_items`,
     `recipes`, or `documents`). Put app-specific annotations on another app's
     collection under `ext.<your app>`.
3. **Start from the closest example** (`get_example`):
   - `documents` — private household document vault (`documents` +
     `document_collections`), AI `classify` handler, `blobs:inspect`, and a
     guest `packet` share surface.
   - `grocery-list` — offline-capable shared list (`grocery_items`) using
     `/_homestead/ui.css`, `listAll()`, and live `watch()` across phones.
   - `recipes` — household recipe book that shares `grocery_items` with
     `grocery-list`.
   - `receipts` — household & HSA receipt tracker with attached blobs.
   - `people` — household member profiles.
4. **Build in a sandbox.** `create_sandbox`, then `sandbox_install` (which returns
   a signed `preview_url`). For follow-up edits in the same sandbox, use
   `sandbox_patch_files` (it automatically bumps the patch version and returns an
   updated `preview_url`).
5. **Prove it works on the sample data:**
   - `sandbox_run_handler` for every handler. Read the logs, not just the
     status.
   - `sandbox_call` the API as the people it's for: `"as": "people/sam"`
     (a member) and `"as": "people/june"` (a guest), not just the admin.
   - `sandbox_preview` every page and open the link it returns. That page is
     signed in and talks to the sandbox.
   - For shared pages, `sandbox_open_share` as the guest.
6. **Check what it asks for.** `validate_app` returns the permission list the
   admin will read and the static security review notes. Fix every warning.
7. **Show the person the preview link**, say in plain words what the app
   will be able to do, and change things they don't like.
8. **Deploy.** Run `homestead deploy` (or install via the Apps & Registry
   console). Raise `version` in `manifest.json` for each new release.

To change or remix an installed or registry app, inspect its files with
`get_app_files` or `get_registry_app_files`, raise the version, and go through
the same sandbox loop. When adding optional fields or new enum values to an
existing collection, bump `schema_version` — additive updates merge
automatically on install.

## Rules for clean, safe apps

- **Ask for the least.** `tasks:read` to show tasks; `receipts:extend` to add
  your own notes to receipts (you can't change their own fields); `:write`
  only if the app creates or deletes records. `*:read` almost never.
- **Declare schemas cleanly.** Use `snake_case` field names, `_time` for
  timestamps, and lowercase AEP-122 collection names. Supported field kinds:
  `string`, `enum`, `number`, `bool`, `timestamp`, `money`, `reference`,
  `array`, and `object`.
- **`ext` is yours alone.** Write only `ext.<your namespace>` (your app id
  with `_` for `-`). Other apps' fields are off limits, and two apps can't
  share a namespace.
- **Apps see household records.** Personal records stay private unless the
  person grants your app access. A page acting for someone sees their
  records too.
- **Handlers have no network and no files.** They run JavaScript (QuickJS)
  with the `homestead` object, for up to 10 seconds of JS CPU and 5,000 calls.
  `fetch` doesn't exist. Do the work with records, links, blobs, state,
  `homestead.ai`, and surfaces.
- **Pages run under a strict CSP, with built-in Rust TSX/TS compilation.**
  Scripts and styles come from files in the bundle plus the hub's shared
  platform modules (`/_homestead/sdk.js`, `/_homestead/ui.css`,
  `/_homestead/ui-runtime.css`, `/_homestead/react.js`, `/_homestead/ui.js`,
  `/_homestead/icons.js`): no inline `<script>`, no external CDNs, no
  `eval`/`Function`, and no external navigation URLs.
- **Write modern React + TypeScript + shadcn/ui directly in `.tsx` files.**
  The hub compiles `.tsx`, `.ts`, and `.jsx` files automatically in Rust (zero
  Node or Vite needed) and maps bare imports:
  - `react` / `react-dom/client` → `/_homestead/react.js`
  - `@homestead/ui` (`Button`, `Card`, `Badge`, `Input`, `Dialog`, `Tabs`,
    `Table`, `Select`, `Checkbox`, `Switch`, `Toaster`, `toast`, `cn`,
    `EmptyState`, `PageHeader`, etc.) → `/_homestead/ui.js`
  - `lucide-react` → `/_homestead/icons.js`
  - `@homestead/sdk` (`connect`, `registerServiceWorker`) → `/_homestead/sdk.js`
  Load `/_homestead/ui.css` and `/_homestead/ui-runtime.css` in `index.html`
  and reference `<script type="module" src="./main.tsx"></script>`.
- **Guests never read records.** Share a snapshot with
  `hs.surfaces.publish(...)`; the guest page reads it with
  `share.content()` and can answer once with `share.respond(...)`.
- **Settings belong in app state** (`hs.state`), not in a fake record.
- **Filters are a CEL subset:** `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`,
  `!`, `timestamp("…")`. There's no `in`; a missing field matches nothing,
  so set booleans like `checked: false` explicitly when you create records.
- **Write for phones and non-technical people:** use `@homestead/ui` shadcn/ui
  components (or `/_homestead/ui.css` for plain HTML/JS apps), support offline
  mode for everyday lists, use plain words, avoid jargon, and show something
  sensible when the list is empty.

## Patterns

| The family wants | Build |
| --- | --- |
| A dedicated shared list (groceries, packing, inventory) | Declare your own collection in `manifest.json` + `<collection>:write` + offline Web SDK + `hs.records.watch()` |
| Live multi-device updates & offline support | `registerServiceWorker()` + `connect({ offline: true })` + `hs.records.listAll()` + `hs.records.watch(collection, onChange)` |
| To react when records change | Declare a native Homebase hook in `manifest.json` `"hooks"` (`before`/`after` `create`/`update`/`delete`) handled by a Homebase worker or webhook |
| Cross-domain workflow between two collections | Call `hs.records.*` + `hs.links.{create,list,delete}` from the app UI, or wire a Homebase hook worker |
| Smart classification or extraction | `await hs.ai.{available,classify,extract,generate}` directly in TSX (degrade gracefully when AI is off) |
| Grandparents or an accountant to see a curated snapshot | A surface page, published with `people` + `files` |
| A reusable custom backend command | Declare a Homebase action in `manifest.json` `"actions"` (invokable via REST, CLI, SDK, and MCP) |
| To remember settings | `await hs.state.get()` / `await hs.state.update(patch)` |
| Extra details on existing records | `ext.<app>` with `<collection>:extend` |

## Before you deploy

- [ ] Pages work as a member and, if shared, as a guest.
- [ ] Any declared `hooks` and `actions` validate cleanly and have minimal scopes.
- [ ] `validate_app` shows no security warnings, and every permission is needed.
- [ ] The person saw the preview and the permission list.
- [ ] `description` says in one sentence what the app does for the family.

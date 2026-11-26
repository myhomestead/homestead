# Building a Homestead app: the agent's guide

You're building an app for a family's Homestead: their data, kept at home,
with small apps they asked for. Work in a sandbox with sample data, show the
person a preview, and propose the install. An admin approves it. You never
install anything for real yourself.

The full reference is `docs/apps.md` (MCP: `read_docs` with
`topic: "reference"`). This guide is the short version: how to work, the
patterns that fit most requests, and the mistakes agents make most.

## How to work

1. **Understand the request in the family's terms.** Who uses it (parents,
   kids, grandparents far away)? On what (phones, mostly)? What should
   happen without anyone opening it? Ask one question if the answer changes
   the design; otherwise pick the simplest reading and say so.
2. **Inspect what's already on the Homestead.** Call `describe_homestead` and
   `list_schemas` to see the collections already registered (`people` is the
   only built-in record collection; all domain collections are defined by apps),
   active bindings, and installed apps.
   - **Reuse an existing collection** whenever it fits, so the family and other
     apps share one source of truth.
   - **Declare your own `collections`** in `manifest.json` (`schema_version: 1`)
     whenever the app needs a new domain concept (like `grocery_items`,
     `recipes`, or `workouts`). Put app-specific annotations on another app's
     collection under `ext.<your app>`.
3. **Start from the closest example** (`get_example`):
   - `grocery-list` — declares its own `grocery_items` collection and uses
     `/_homestead/ui.css`, `listAll()`, and live `watch()` across devices.
   - `receipt-tagger` — declares `receipts`, tags new records via a trigger
     handler using `receipts:extend`, and runs a handler from its page.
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
   admin will read and the steward's notes (including any schema overlaps). Fix
   every warning.
7. **Show the person the preview link**, say in plain words what the app
   will be able to do, and change things they don't like.
8. **`propose_app`**, then tell them an admin needs to approve it in the
   console. `get_proposal` tells you if it was approved or turned down, and
   why.

To change an installed app, start from its current version (it's in
`describe_homestead`), raise the version, and go through the same loop. If you
add optional fields or enum values, bump `schema_version`—additive updates apply
automatically. Breaking schema changes open a `schema_migration` proposal.

To mesh two apps that already exist on the Homestead:
- Use `suggest_bindings` and `propose_binding` for 1-to-1 overlapping schemas
  (even for compiled native mobile apps).
- Build a small **Bridge** app with `triggers` + `homestead.links` for
  cross-domain workflows (like adding recipe ingredients to `grocery_items`).

## Rules that save you a rejected proposal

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
  with the `homestead` object, for up to 10 seconds and 5,000 calls. `fetch`
  doesn't exist. Do the work with records, links, state, and surfaces.
- **Pages run under a strict CSP, with built-in Rust TSX/TS compilation.**
  Scripts and styles come from files in the bundle plus the hub's shared
  platform modules (`/_homestead/sdk.js`, `/_homestead/ui.css`,
  `/_homestead/ui-runtime.css`, `/_homestead/react.js`, `/_homestead/ui.js`,
  `/_homestead/icons.js`): no inline `<script>`, no external CDNs, no
  `eval`/`Function`.
- **Write modern React + TypeScript + shadcn/ui directly in `.tsx` files.**
  The hub compiles `.tsx`, `.ts`, and `.jsx` files automatically in Rust (zero
  Node or Vite needed) and maps bare imports:
  - `react` / `react-dom/client` → `/_homestead/react.js`
  - `@homestead/ui` (`Button`, `Card`, `Badge`, `Input`, `Dialog`, `Tabs`,
    `Table`, `Select`, `Checkbox`, `Switch`, `Toaster`, `toast`, `cn`,
    `EmptyState`, `PageHeader`, etc.) → `/_homestead/ui.js`
  - `lucide-react` → `/_homestead/icons.js`
  - `@homestead/sdk` (`connect`) → `/_homestead/sdk.js`
  Load `/_homestead/ui.css` and `/_homestead/ui-runtime.css` in `index.html`
  and reference `<script type="module" src="./main.tsx"></script>`.
- **Guests never read records.** Share a snapshot with
  `homestead.surfaces.publish(...)`; the guest page reads it with
  `share.content()` and can answer once with `share.respond(...)`.
- **Settings belong in app state** (`homestead.state`), not in a fake record.
- **Filters are a CEL subset:** `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`,
  `!`, `timestamp("…")`. There's no `in`; a missing field matches nothing,
  so set booleans like `checked: false` explicitly when you create records.
- **Write for phones and non-technical people:** use `@homestead/ui` shadcn/ui
  components (or `/_homestead/ui.css` for plain HTML/JS apps), use plain words,
  avoid jargon, and show something sensible when the list is empty.

## Patterns

| The family wants | Build |
| --- | --- |
| A dedicated shared list (groceries, packing, inventory) | Declare your own collection in `manifest.json` + `<collection>:write` + `/_homestead/ui.css` + `hs.records.watch()` |
| Live multi-device updates | `hs.records.listAll()` on load + `hs.records.watch(collection, onChange)` |
| Something to happen every week | A `schedule` handler (five-field cron, the hub's local time) |
| To react when something is added | A `triggers` handler; check `event.actor` if needed; an app never sees its own writes (chained trigger depth max 4) |
| Two apps sharing one collection with different names | `suggest_bindings` → `propose_binding` (declarative `app_collection_bindings`) |
| Cross-domain workflow between two collections | A Bridge app with `triggers` and `homestead.links.{create,list,delete}` |
| Grandparents to see something | A surface page, published with `people` + `files` |
| A button that does real work | A handler with `"from_pages": true`, run with `hs.handlers.run(id, input)` |
| To remember settings | `homestead.state.get()` / `state.update(patch)` |
| Extra details on existing records | `ext.<app>` with `<collection>:extend` |

## Before you propose

- [ ] Every handler ran in the sandbox and returned what you expected.
- [ ] Pages work as a member and, if shared, as a guest.
- [ ] `validate_app` shows no steward warnings, and every permission is
      needed.
- [ ] The person saw the preview and the permission list.
- [ ] `description` says in one sentence what the app does for the family.


## Building One-Way Source Plugins (`kind: "source"`)

Source plugins bring external data (emails, local folders, REST APIs, webhooks) into your Homestead through a strictly **one-way airlock**:

- **Zero vault read access:** `homestead.records`, `homestead.links`, `homestead.blobs.readText`, and `homestead.ai` do not exist in the Source runtime.
- **Allowlisted HTTPS & host-injected auth:** Declare exact hostnames in `capabilities.network.allow` and credentials in `capabilities.auth` (`none`, `api_key`, `basic`, `oauth2`). Never hardcode keys; the hub injects auth headers automatically.
- **Large attachments:** Use `homestead.net.fetchToBlob(url, { mime_type, file_name, extract_json_base64? })` so large PDFs/images stream directly into content-addressed `blobs` without entering QuickJS memory.
- **Universal `IngestItem` envelope:** Call `homestead.ingest.emit({ external_id, kind, title, text, blobs, data, group_key, source_url, hints })` (and `homestead.ingest.delete(external_id)` for removals).
- **Offline sandbox testing:** Use `create_sandbox` → `sandbox_install_source` → `sandbox_test_source` (with `mock_http` / `mock_files` and `deliver_to_app`) → `validate_source` → `propose_source`. Reference examples are available via `get_example` (`source:gmail`, `source:folder-watcher`, `source:quick-drop`).

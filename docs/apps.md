# Building Homestead apps

An app is a bundle: a `manifest.json` and the files it names. The hub
validates the bundle, shows an admin what permissions and collections it asks
for along with static security notes, and runs it inside an isolated
zero-network sandbox.

## Manifest

```json
{
  "manifest_version": 1,
  "id": "grocery-list",
  "display_name": "Grocery List",
  "version": "1.0.0",
  "description": "The family's shared grocery list with live sync across phones.",
  "schema_version": 1,
  "collections": [
    {
      "name": "grocery_items",
      "type_name": "grocery_item",
      "id_prefix": "gr",
      "description": "Items on the family's shared grocery list",
      "fields": [
        { "name": "item", "kind": "string", "required": true, "description": "What to buy" },
        { "name": "aisle", "kind": "string", "description": "Store section or aisle" },
        { "name": "quantity", "kind": "string", "description": "How much to get" },
        { "name": "checked", "kind": "bool", "description": "Whether it is in the cart" },
        { "name": "checked_time", "kind": "timestamp", "description": "When it was checked off" }
      ]
    }
  ],
  "permissions": ["grocery_items:write"],
  "extensions": [],
  "pages": {"entry": "index.html"},
  "hooks": [
    {"id": "on-item-created", "collection": "grocery_items", "phase": "after", "event": "create"}
  ],
  "actions": [
    {"id": "send-weekly-list", "description": "Send the weekly grocery summary"}
  ],
  "surfaces": [
    {"id": "weekly", "display_name": "This week's list", "page": "weekly.html"}
  ]
}
```

| Field | Rules |
| --- | --- |
| `manifest_version` | Always `1` for now |
| `id` | Lowercase letters, digits and hyphens, starting with a letter (AEP-122) |
| `version` | `major.minor.patch` |
| `schema_version` | Positive integer (defaults to `1`); bump when updating `collections` |
| `collections` | Optional array of collection schemas this app defines (see below) |
| `permissions` | Scopes, below |
| `ai` | Optional AI metadata: `{ "required": false, "tiers": ["fast", "smart", "vision"], "default_local_only": false, "reason": "..." }` (see [App AI Service](./app-ai-service.md)) |
| `extensions` | The `ext.<namespace>` keys the app may write. Left out, it's the ID with `_` for `-`; `[]` means none |
| `pages.entry` | The app's main page, for household members |
| `hooks` | Optional declarative Homebase lifecycle hooks (`before`/`after` `create`/`update`/`delete`, delivered to a Homebase worker or optional `http_url`) automatically provisioned on install and cleaned up on uninstall |
| `actions` | Optional declarative Homebase custom actions (`POST /v1/actions/{app_id}-{id}:invoke`), automatically exposed across REST, CLI, SDK, and MCP and cleaned up on uninstall |
| `surfaces` | Pages the app can share with guests by invite |

Unknown fields are rejected, so typos fail loudly.

### Dynamic schemas (`collections`)

Homestead ships only two platform primitives:
- **`people`** (the sole built-in record collection: identity, roles, passkeys, invites, sharing)
- **`blobs`** (content-addressed file storage with `blobs:inspect`)

Every domain collection (`documents`, `grocery_items`, `receipts`, `recipes`, etc.) is declared by the apps that use it. Supported field kinds:

- `string`
- `enum` (`values: string[]`)
- `number`
- `bool`
- `timestamp` (RFC 3339, normalized to canonical UTC)
- `money` (`{ amount: number, currency_code: string }`)
- `reference` (`collection: string` — `"people"`, `"blobs"`, or any collection declared by the app or already registered on the Homestead)
- `array` (`of: Kind`)
- `object` (`fields: Field[]` — structured nested objects validated recursively)

Collection names follow AEP-122 (lowercase ASCII starting with a letter, `[a-z0-9_]`, max 48 chars). `id_prefix` is an optional 2-letter prefix (defaults to the first 2 letters of `name`). Reserved names (`people`, `blobs`, `apps`, `invites`, `sessions`, `shares`, `sandboxes`, `backups`, `changes`, `types`, `examples`, `homestead`, `oauth`, `auth-events`, `access-log`, `agent-connections`, `oauth-requests`) cannot be declared.

When an app is installed or upgraded (`POST /v1/apps:install`), the hub provisions new collections directly and merges compatible additive updates (new optional fields, new enum values, relaxed `required`) into existing collections automatically. App-specific annotations on another app's collection live under `ext.<app_namespace>`.

### Scopes

| Scope | Allows |
| --- | --- |
| `<collection>:read` | Reading that collection, such as `grocery_items:read` |
| `<collection>:extend` | Reading it, and changing only the app's own `ext` fields on existing records |
| `<collection>:write` | Reading, creating, changing and deleting |
| `*:read` | Reading every collection |
| `blobs:read`, `blobs:write` | Files and `blobs:inspect` |
| `ai:use` | Homestead-brokered text generation, classification, and structured JSON extraction (`fast` / `smart` tiers) |
| `ai:vision` | Passing `blobs/{id}` images or PDFs to the `vision` tier (also requires `ai:use` and `blobs:read`) |
| `sandboxes:write`, `schema:read` | For builder agents; see the API reference |

Ask for the least that works: an app that only annotates receipts wants
`receipts:extend`, not `receipts:write`. For AI features, prefer
`ai: { "required": false }` and check `hs.ai.available()` so your app degrades
gracefully when AI is turned off. See [App AI Service](./app-ai-service.md) for
capability tiers, local-only privacy locks, and daily quotas.

## Rules the hub enforces

- **Declared fields are validated.** Every record matches its collection's live
  schema (`GET /v1/types`). App-specific annotations go under `ext.<namespace>`.
- **Apps can't touch each other's fields.** An app may only write its own
  `ext` namespaces. Trying to change or remove another's is refused.
- **Apps see the collections their permissions name.** Every record currently
  belongs to the household (`owner` is `"household"`).
- **File paths** in a bundle are relative and limited to letters, digits,
  `-`, `_` and `.`, so a bundle can't write outside itself.

## The install screen

The hub turns a manifest into the plain-language list an admin reviews
(`POST /v1/apps:previewInstall` returns `permissions`, `collections`,
`new_scopes`, and static security `review` notes), for example:

- Read and change documents
- Read and save files
- Use your Homestead's AI model
- Register hook "on-item-created" (after create on grocery_items)
- Register custom action "send-weekly-list"
- Share a page with people you invite: "Document Packet"

## Installing

Bundles are sent as JSON, with every file base64-encoded:

```json
{"files": {"manifest.json": "<base64>", "index.html": "<base64>", "app.js": "<base64>"}}
```

| What | Route | Who |
| --- | --- | --- |
| Preview an install | `POST /v1/apps:previewInstall` | admins |
| Install or upgrade | `POST /v1/apps:install` | admins |
| Preview disk sync | `POST /v1/apps/{id}:previewSyncFromDisk` | admins |
| Sync manifest/snapshot from disk | `POST /v1/apps/{id}:syncFromDisk` | admins |
| Undo recent changes by app | `POST /v1/apps/{id}:undoChanges` | admins |
| App storage folder settings | `GET/PATCH /v1/homestead/app-storage-settings` | admins (`PATCH` local-only) |
| Versions | `GET /v1/apps/{id}/versions` | admins |
| Roll back | `POST /v1/apps/{id}:rollback` `{"version": "1.0.0"}` | admins |
| Export its data | `GET /v1/apps/{id}:exportData` | admins |
| Uninstall | `POST /v1/apps/{id}:uninstall` `{"data": "keep" \| "delete"}` | admins |

- The preview lists everything the app may do in plain words, `new_scopes`,
  declared `collections`, and static security `review` notes.
- An upgrade needs a higher version. Every version is kept, so rollback is
  instant.
- The hub signs each bundle's digest with its own Ed25519 key (`GET /v1/homestead`
  → `bundle_public_key`).
- Uninstalling removes the app while preserving household records.
  `"data": "delete"` also removes the app's `ext` fields from every record
  through the normal change log; `"keep"` leaves them.
- **Live on-disk workspace:** Installed apps are materialized directly on disk
  under `apps/<id>/` inside your Homestead workspace folder (`~/homestead` by
  default, configurable via `--dir`, `HOMESTEAD_DIR`, `--apps-dir`,
  `HOMESTEAD_APPS_DIR`, or `PATCH /v1/homestead/app-storage-settings`). Code
  edits (`.tsx`, `.ts`, `.jsx`, `.js`, `.css`, `.html`)
  take effect immediately, while changes to `manifest.json` wait for admin
  review via `:previewSyncFromDisk` / `:syncFromDisk`. Unregistered folders
  with a `manifest.json` placed in `~/homestead/apps/<new-id>/` are discovered
  automatically (`GET /v1/apps/local-discovered`) for 1-click Preview & Install
  (`:previewLocal` / `:installLocal`). The workspace root also auto-provisions
  `README.md`, `.gitignore` (ignoring `data/`), `.mcp.json`,
  `.homestead/{schema.json,homestead.d.ts,modules.d.ts}`, `AGENTS.md`,
  `CLAUDE.md`, and Agent Skills under `.agents/skills/` and `.claude/skills/`.

## Hooks & Actions (Homebase Automation)

Apps can declare native Homebase **lifecycle hooks** and **custom actions** in
`manifest.json` instead of shipping embedded server runtimes. On `install` or
`syncFromDisk`, Homestead provisions each entry under `<app_id>-<id>` in
Homebase's Hooks & Actions engine (auto-creating a Pull Worker if needed), and
cleans them up automatically on `uninstall`:

```json
{
  "hooks": [
    {
      "id": "notify-new-item",
      "collection": "grocery_items",
      "phase": "after",
      "event": "create",
      "filter_cel": "record.checked == false"
    }
  ],
  "actions": [
    {
      "id": "summarize",
      "description": "Summarize the active grocery list",
      "allow_cel": "actor.is_authenticated == true"
    }
  ]
}
```

- **Any language works:** External workers (TypeScript, Python, Go, Rust, or
  webhooks) connect over Homebase's Pull Worker queue or HTTP callback and
  receive the same lifecycle events and action invocations across REST, CLI,
  SDK, and MCP.
- **Interactive UI flows:** App pages can also call `hs.records.*`,
  `hs.links.*`, `hs.blobs.*`, `hs.ai.*`, `hs.surfaces.*`, and `hs.state.*`
  directly from TSX without needing a server-side handler.
- Inspect and manage provisioned hooks, actions, workers, and delivery logs in
  the Web Console under **Automation** (`#/automation`). See
  [Hooks & Actions](./hooks-and-actions.md) for the full specification.

## The offline-first page SDK and UI kit

Pages import the SDK from their own origin. Every app origin serves:
- **`/_homestead/sdk.js`** — the zero-build offline-first ES module SDK matched to the hub's version
- **`/_homestead/sw.js`** — service worker helper for caching app shell assets offline
- **`/_homestead/sdk.d.ts`** (and alias `/_homestead/homestead.d.ts`) — dynamic TypeScript definitions generated from the live collection schemas (also available at `GET /v1/types:typescript`)
- **`/_homestead/ui.css`** — optional zero-dependency stylesheet with Homestead's design tokens and responsive 44px touch primitives (`.hs-page`, `.hs-card`, `.hs-row`, `.hs-stack`, `.hs-btn`, `.hs-btn-primary`, `.hs-btn-danger`, `.hs-field`, `.hs-list`, `.hs-empty`, `.hs-pill`, `.hs-muted`)
- **`/_homestead/react.js`**, **`/_homestead/ui.js`**, **`/_homestead/icons.js`**, **`/_homestead/ui-runtime.css`** — prebuilt React + shadcn/ui + Lucide runtime for zero-build `.tsx` apps

```js
import { connect, registerServiceWorker } from "/_homestead/sdk.js";

registerServiceWorker();
const hs = await connect({ offline: true }); // signs in + enables IndexedDB cache/outbox
const me = await hs.me();                    // {principal: "apps/grocery-list", acting_for: "people/sam", role}
const items = await hs.records.listAll("grocery_items", { order_by: "create_time" });
const stop = hs.records.watch("grocery_items", (change) => {
  // live updates across open tabs and devices via /v1/changes long-poll
});
const blob = await hs.blobs.upload(file);
img.src = hs.blobs.url(blob.path);           // signed, so it works in <img>
```

| Call | Does |
| --- | --- |
| `connect(options?)` | Returns a client. With no token yet, sends the person through sign-in and back. Pass `{ offline: true }` for IndexedDB caching and offline mutation queueing |
| `registerServiceWorker()` | Registers `/_homestead/sw.js` so the app opens offline |
| `offline.{status, onStatus, syncNow, pendingCount}` | Inspect online/offline/syncing state and flush queued offline edits |
| `me()`, `info()`, `types()` | Current principal, Homestead info, and live collection schemas |
| `state.get()`, `state.update(patch)` | The app's per-app JSON state (up to 256 KB) |
| `records.list(collection, opts)` | One page of records |
| `records.listAll(collection, opts)` | Auto-paginates all records (up to `limit`, default 10,000) |
| `records.get/create/update/delete/undelete/revisions` | Record CRUD, soft-delete restore, and revision history |
| `records.watch(collection, onChange, opts)` | Long-polls `/v1/changes` with automatic exponential backoff and returns `unsubscribe()` |
| `blobs.get(path)`, `blobs.inspect(path)`, `blobs.url(path)`, `blobs.upload(file)`, `blobs.download(path)`, `blobs.downloadText(path)`, `blobs.delete(path)` | Full file metadata, text/PDF inspection, signed URLs, uploads, downloads, and deletion |
| `surfaces.publish(surface, opts)`, `surfaces.get(share)` | Publish or inspect guest shares directly from pages |
| `ai.capabilities()`, `ai.available()` | Check live AI availability, tiers, `local_only`, and `remaining_today` (`GET /v1/ai/capabilities`) |
| `ai.generate(req)`, `ai.stream(req, onDelta?, opts?)` | Run JSON or SSE streaming AI generation (`POST /v1/ai:generate`; supports `AbortSignal`) |
| `ai.classify(req)`, `ai.extract(req)` | Structured enum classification and JSON schema extraction built on `POST /v1/ai:generate` |
| `share.content()`, `share.respond(value)` | On a shared page (opened with `?share=`); `share` is `null` otherwise |
| `hub`, `token()` | The hub's address and the current token |

Errors throw `HomesteadError` with the API's `status`, `title` and `detail`.
A 401 sends the page back through sign-in. The SDK works the same in a
sandbox preview: it sees the `--<sandbox>` in the page's address and talks
to that sandbox.

## Pages

Each app gets its own browser origin: `<app>.apps.<hub host>`, such as
`grocery-list.apps.localhost:8787` (`*.localhost` points at this computer in
current browsers). Separate origins keep one app's page from reading
another's storage or using the hub's sign-in. `manifest.json` is never
served. Pages get a strict Content-Security-Policy, and every file carries the
bundle's digest and signature in `X-Homestead-Bundle-Digest` and
`X-Homestead-Bundle-Signature`.

## Page tokens

An app page needs a token to call the API. It sends the signed-in person to
the hub:

```
GET {hub}/v1/apps/{id}:authorizePage?return_to=/index.html
```

The hub checks their session cookie and sends them back to
`{app origin}/index.html#homestead_token=hsp_…`. The page reads the token
from the fragment (and removes it from the address bar), then calls
the API with `Authorization: Bearer`. A page token lasts 12 hours, acts as
the app *for that person*, and can never do more than either of them.

## Sharing pages with guests

A page publishes a share of one of the app's surfaces via `hs.surfaces.publish`
(for example, the `packet` surface in the `documents` app):

```js
const share = await hs.surfaces.publish("packet", {
  people: ["people/june", "people/lou"],
  data: { title: "2026 Tax Packet", documents }, // what the page shows, up to 256 KB
  files: documentBlobs,                          // blobs the page may load (requires blobs:read)
  expire_time: "2026-12-31T00:00:00Z",           // optional
  share: "shares/sh…",                           // optional: update an existing share
});
// share.open_link → {hub}/v1/shares/sh…:open
const { responses } = await hs.surfaces.get(share.path);
```

Guests never read records. They see the share's `data` snapshot and its
`files`, and can leave one response each (a heart, an RSVP, or a note).

The guest's path:

1. An admin makes an invite for them, optionally naming the share:
   `POST /v1/invites {"person": "people/june", "share": "shares/sh…"}`.
2. They tap the link and land on `/i/{invite}`. It waits for a real tap, so
   link previews in messaging apps can't use the invite.
3. Tapping Open claims the invite and sets a cookie for this device.
4. They go to `/v1/shares/{id}:open`, which mints a 2-hour share token and
   sends them to the surface page on the app's origin:
   `{app origin}/{page}?share={id}#homestead_token=hsv_…`.
5. The page calls `GET /v1/shares/{id}:content` and
   `POST /v1/shares/{id}:respond`. Files use `hs.blobs.url(path)`
   (`/v1/blobs/{id}:download?access_token=…`).

Admins list shares at `GET /v1/shares?person=&app=`, see responses at
`GET /v1/shares/{id}`, and revoke with `DELETE /v1/shares/{id}`.

## Cookies

The hub's own pages sign in with an `HttpOnly`, `SameSite=Lax` cookie
(`set_cookie: true` on passkey sign-in or invite claims). A cookie is enough
to read, but anything that changes data also needs the
`X-Homestead-Request` header, which other sites can't send. The cookie is
host-only, so app origins (`*.apps.<host>`) never receive it.

## Sandboxes

A sandbox is a throwaway Homestead with a made-up family (4 people, plus sample
records seeded into registered collections), for building and previewing apps
without touching real data.

```
POST /v1/sandboxes {"copy_apps": true, "sample_data": true, "ai_mode": "stub"}
→ {"id": "sb…", "api_base": "{hub}/sandboxes/sb…/v1", "token": "hss_…",
   "preview_origin": "http://<app>--sb….apps.localhost:8787", "ai_mode": "stub"}
```

- It's a full hub of its own, in memory: its own data, apps, schemas, runtime,
  and tokens.
- `ai_mode` defaults to `"stub"` (offline deterministic schema-conforming stubs,
  `provider_kind: "sandbox_stub"`). Opting into `"ai_mode": "live"` delegates to
  the Homestead's configured AI provider with a hard 5-call lifetime cap while
  still isolating blobs and policies to the sandbox's own store.
- `copy_apps` installs the real Homestead's apps (code/schemas only, never real
  data), so an upgrade or bridge can be tested against them.
- Pages preview on `<app>--<sandbox>.apps.<host>`.
- Admins and apps with `sandboxes:write` can make them (up to 5 active, 2 hours
  idle timeout).

## Live sync & offline changes

An offline-capable page lists what it needs once, then follows the change feed:

```
GET /v1/changes                       → {"results": [], "next_cursor": "812"}
GET /v1/changes?since=812&wait=30     → {"results": [
    {"op": "upsert", "path": "grocery_items/gr1", "record": {...}, "cursor": "813"},
    {"op": "remove", "path": "grocery_items/gr9", "cursor": "815"}],
  "next_cursor": "815"}
```

- `upsert` carries the latest record. `remove` means it was deleted or is no
  longer visible.
- `wait` (up to 30 seconds) holds the request until something changes.

## API reference

Every route is under the hub's address, and inside a sandbox under
`/sandboxes/{id}` too. Lists take `max_page_size`, `page_token`, `filter` (a
subset of CEL), and `order_by`. Errors are RFC 9457 problem details.

**Records** (`people` plus any dynamically registered collection):

| Route | Scope | Notes |
| --- | --- | --- |
| `GET /v1/{collection}` | `{collection}:read` or `*:read` | `show_deleted=true` includes soft-deleted |
| `GET /v1/{collection}/{id}` | read | Returns an `ETag` |
| `GET /v1/{collection}/{id}/revisions` | read | Every revision |
| `POST /v1/{collection}?id=` | `{collection}:write` | `id` is optional |
| `PATCH /v1/{collection}/{id}` | write | JSON Merge Patch; `If-Match` to guard |
| `DELETE /v1/{collection}/{id}` | write | Soft delete |
| `POST /v1/{collection}/{id}:undelete` | write | |
| `GET /v1/search?q=` | read | Global SQLite FTS5 search across permitted collections |
| `GET /v1/types` | any | Live registered collections and their fields |
| `GET /v1/types:typescript` | any | Generated TypeScript definitions for live collections |
| `POST /v1/types` | admin | Register a new collection directly |

PATCH bodies that only touch `ext` need `extend`; anything else needs `write`.

**The app itself** (its token or its pages): `GET/PATCH /v1/apps/{id}/state`
and `POST /v1/apps/{id}:publishSurface`.

**Files:** `POST /v1/blobs` (raw body; `blobs:write`), `GET /v1/blobs`,
`GET /v1/blobs/{id}`, `GET /v1/blobs/{id}:inspect` (`blobs:read`),
`GET /v1/blobs/{id}:download` (`blobs:read`), `DELETE /v1/blobs/{id}`.

**Services** an app or assistant can ask for with a scope:

| Scope | Routes |
| --- | --- |
| `ai:use`, `ai:vision` | `GET /v1/ai/capabilities`, `POST /v1/ai:generate` (JSON or `stream: true` SSE with `delta`/`done`/`error` events; see [App AI Service](./app-ai-service.md)) |
| `sandboxes:write` | `POST /v1/sandboxes`, `GET /v1/sandboxes`, `DELETE /v1/sandboxes/{id}`, and everything under `/sandboxes/{id}/` |
| `schema:read` | MCP schema inspection tools (`GET /v1/types` needs no scope) |

**Admin only:** `GET/PATCH /v1/homestead`, `GET /v1/homestead/stats`,
`GET/PATCH /v1/homestead/ai-settings`, `GET /v1/homestead/ai-models`,
`POST /v1/homestead/ai-settings:test`, `GET/PATCH /v1/apps/{id}/ai-policy`,
`/v1/apps…` (install, preview, versions, runs, rollback, undoChanges,
uninstall, export, issue tokens), `/v1/registry…`, `/v1/types` (POST),
`/v1/invites`, `/v1/people/{p}/devices` and `/passkeys`, `GET /v1/auth-events`,
and `GET /v1/shares`.

**Sync:** `GET /v1/changes?since=&wait=`, for anyone signed in, filtered to
what they may read.

**Agents** connect over MCP at `POST /mcp` with an OAuth token; see
`docs/agents.md`.

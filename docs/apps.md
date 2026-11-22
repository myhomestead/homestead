# Building Homestead apps

An app is a bundle: a `manifest.json` and the files it names. The hub
checks the bundle, shows an admin what it asks for, and runs it.

## Manifest

```json
{
  "manifest_version": 1,
  "id": "photo-digest",
  "display_name": "Photo Digest",
  "version": "1.0.0",
  "description": "A weekly pick of the kids' photos for the grandparents.",
  "permissions": ["photos:read", "blobs:read", "people:read"],
  "extensions": ["photo_digest"],
  "pages": {"entry": "index.html"},
  "handlers": [
    {"id": "send", "file": "send.js", "schedule": "0 9 * * SUN"},
    {"id": "tag", "file": "tag.js", "triggers": [{"collection": "photos", "on": ["create"]}]}
  ],
  "surfaces": [
    {"id": "weekly", "display_name": "This week's photos", "page": "weekly.html"}
  ]
}
```

| Field | Rules |
| --- | --- |
| `manifest_version` | Always `1` for now |
| `id` | Lowercase letters, digits and hyphens, starting with a letter (AEP-122) |
| `version` | `major.minor.patch` |
| `permissions` | Scopes: `<collection>:read`, `<collection>:write`, or `*:read`. `blobs` covers files |
| `extensions` | The `ext.<namespace>` keys the app may write. Defaults to the ID with `_` for `-` |
| `pages.entry` | The app's main page, for household members |
| `handlers` | JavaScript files run in the hub's sandbox: on a five-field cron `schedule`, on `triggers` when records are created, updated or deleted, or when called |
| `surfaces` | Pages the app can share with people by invite |

Unknown fields are rejected, so typos fail loudly.

## Rules the hub enforces

- **Core fields are shared.** A record's top level holds only its type's
  fields (see `crates/core/src/schema.rs`). Anything app-specific goes under
  `ext.<namespace>`.
- **Apps can't touch each other's fields.** An app may only write its own
  `ext` namespaces. Trying to change or remove another's is refused.
- **Apps see household data only**, in the collections their permissions
  name. Personal records stay with their owners.
- **A trigger needs a permission** for the collection it watches.
- **File paths** in a bundle are relative and limited to letters, digits,
  `-`, `_` and `.`, so a bundle can't write outside itself.

## The install screen

`Manifest::permission_summary` turns a manifest into the plain-language list
an admin approves, for example:

- Read photos
- Add its own fields to records (photo_digest)
- Run "send" on a schedule (0 9 * * SUN)
- Run "tag" when photos are created
- Share a page with people you invite: "This week's photos"

## Installing

Bundles are sent as JSON, with every file base64-encoded:

```json
{"files": {"manifest.json": "<base64>", "index.html": "<base64>", "send.js": "<base64>"}}
```

| What | Route | Who |
| --- | --- | --- |
| Preview an install | `POST /v1/apps:previewInstall` | admins |
| Install or upgrade | `POST /v1/apps:install` | admins |
| Versions | `GET /v1/apps/{id}/versions` | admins |
| Roll back | `POST /v1/apps/{id}:rollback` `{"version": "1.0.0"}` | admins |
| Export its data | `GET /v1/apps/{id}:exportData` | admins |
| Uninstall | `POST /v1/apps/{id}:uninstall` `{"data": "keep" \| "delete"}` | admins |

- The preview lists everything the app may do in plain words, plus
  `new_scopes`: what this version asks for that the installed one didn't.
- An upgrade needs a higher version. Every version is kept, so rollback is
  instant.
- The hub signs each bundle's digest with its own Ed25519 key. The public
  key is at `GET /v1/homestead` (`bundle_public_key`), so browsers can check
  app code later even when it comes through the relay.
- Uninstalling with `"data": "delete"` removes the app's `ext` fields from
  every record, through the normal change log. `"keep"` leaves them.
- Agents don't install apps directly. They propose installs, and an admin
  approves them.

## Handlers

A handler file defines `run(event)`, which may be `async`. The return value
is saved with the run.

```js
async function run(event) {
  const { results } = homestead.records.list("photos", {
    filter: 'capture_time >= timestamp("2026-11-15T00:00:00Z")',
    order_by: "-capture_time",
  });
  homestead.log(`found ${results.length} photos`);
  return { count: results.length };
}
```

| Event `type` | When |
| --- | --- |
| `schedule` | The handler's cron `schedule` came due. A schedule missed while the hub was off runs once |
| `record.create`, `record.update`, `record.delete` | A trigger matched. `event.path` and `event.record` hold the record. An app never sees its own writes |
| `call` | An admin or agent called `POST /v1/apps/{id}:runHandler` `{"handler": "...", "input": {...}}`. `event.input` holds the input |

The `homestead` object:

| Call | Does |
| --- | --- |
| `records.list(collection, {filter, order_by, max_page_size, page_token})` | Lists records, as `GET /v1/{collection}` |
| `records.get(path)` | One record |
| `records.create(collection, body, {id})` | Creates a record |
| `records.update(path, patch, {etag})` | JSON Merge Patch |
| `records.delete(path)` | Soft delete |
| `blobs.get(path)`, `blobs.readText(path)` | File metadata, or a text file's content (up to 5 MB) |
| `log(...)` | Adds a line to the run's log (`console.log` works too) |

Every call runs as the app, with the same checks as the HTTP API.

**Sandbox:** each run gets a fresh QuickJS engine with no file system or
network, 64 MB of memory and 10 seconds. A run is capped at 5,000
`homestead` calls and 500 log lines. Runs are listed at
`GET /v1/apps/{id}/runs` (the latest 200 per app).

The original plan said WASM. QuickJS came first because agents write
JavaScript well and it needs no build step. A WASM path can use the same
`homestead` API later.

**Known gap:** QuickJS can't cleanly free an engine whose async code was cut
off after an `await`, so those runs leak their engine (up to 64 MB) instead
of crashing the hub. Running handlers in a separate process would fix this
and add a second wall around app code.

## Pages

Each app gets its own browser origin: `<app>.apps.<hub host>`, such as
`chores.apps.localhost:8787` (`*.localhost` points at this computer in
current browsers). Separate origins keep one app's page from reading
another's storage or using the hub's sign-in. Handler files and
`manifest.json` are never served. Pages get a strict Content-Security-Policy,
and every file carries the bundle's digest and signature in
`X-Homestead-Bundle-Digest` and `X-Homestead-Bundle-Signature`.

## Page tokens

An app page needs a token to call the API. It sends the signed-in person to
the hub:

```
GET {hub}/v1/apps/{id}:authorizePage?return_to=/index.html
```

The hub checks their session cookie and sends them back to
`{app origin}/index.html#homestead_token=hsp_…`. The page reads the token
from the fragment (and should remove it from the address bar), then calls
the API with `Authorization: Bearer`. A page token lasts 12 hours, acts as
the app *for that person*, and can never do more than either of them: it
sees household records and that person's own, only in the app's scopes, and
members still can't change `people`.

## Sharing pages with guests

A handler publishes a share of one of the app's surfaces:

```js
const share = homestead.surfaces.publish("weekly", {
  people: ["people/june", "people/lou"],
  data: { title: "This week", photos },   // what the page shows, up to 256 KB
  files: photos,                          // blobs the page may load
  expire_time: "2026-12-31T00:00:00Z",    // optional
  share: "shares/sh…",                    // optional: update an existing share
});
// share.open_link → {hub}/v1/shares/sh…:open
const { responses } = homestead.surfaces.get(share.path);
```

Guests never read records. They see the share's `data` snapshot and its
`files`, and can leave one response each (a heart, an RSVP).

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
   `POST /v1/shares/{id}:respond`. Images can use
   `/v1/blobs/{id}:download?access_token=…`, since `<img>` can't send
   headers.

Admins list shares at `GET /v1/shares?person=&app=`, see responses at
`GET /v1/shares/{id}`, and revoke with `DELETE /v1/shares/{id}`.

## Cookies

The hub's own pages sign in with an `HttpOnly`, `SameSite=Lax` cookie
(`set_cookie: true` on passkey sign-in or invite claims). A cookie is enough
to read, but anything that changes data also needs the
`X-Homestead-Request` header, which other sites can't send. The cookie is
host-only, so app origins (`*.apps.<host>`) never receive it.

## Notifications

```js
homestead.notify(["people/june", "people/lou"], "New photos of the kids", { share: "shares/sh…" });
homestead.notify("people/sam", "Chores are due", { link: "<app origin>/index.html" });
```

Each message lands in the outbox, `GET /v1/notifications`:

- **`link` (the default):** the message waits as `pending`, and a family
  member copies it into whatever they already use with that person, then
  marks it sent (`POST /v1/notifications/{id}:markSent`).
- **`email`:** used automatically when the Homestead has SMTP settings
  (`PATCH /v1/homestead/email-settings`) and the person has an `email`. It's
  sent in the background and marked `sent` or `failed`.
- Push and SMS come with the front door. Until then, those people get
  `link`.

Rules: messages are 1–500 characters; an app may send one person 20 a day;
links must point at this Homestead or the app's own pages, so an app can't
use the family's trust to send someone elsewhere. Admins see every
notification. Members see their own, which makes the outbox their in-app
feed too. The SMTP password is write-only.

## Sandboxes

A sandbox is a throwaway Homestead with a made-up family (4 people, a few
weeks of events, receipts, bank transactions, 10 photos and 3 documents),
for building and previewing apps without touching real data.

```
POST /v1/sandboxes {"copy_apps": true, "sample_data": true}
→ {"id": "sb…", "api_base": "{hub}/sandboxes/sb…/v1", "token": "hss_…",
   "preview_origin": "http://<app>--sb….apps.localhost:8787"}
```

- It's a full hub of its own, in memory: its own data, apps, runtime and
  tokens. Its token doesn't work on the real Homestead, and real tokens
  don't work in it.
- `copy_apps` installs the real Homestead's apps (code only, never data), so
  an upgrade can be tried against them.
- Pages preview on `<app>--<sandbox>.apps.<host>`, a separate origin from
  both the real apps and the hub.
- Admins and apps with the `sandboxes:write` scope can make them. There are
  at most five, and each lasts two hours after its last use.

## Proposals

Agents (apps with `proposals:write`) and members don't change things
directly. They propose, and an admin approves:

```json
POST /v1/proposals
{"kind": "record_changes", "title": "Merge a duplicate Costco receipt",
 "summary": "r2 matches r1 by merchant, date and total.",
 "changes": [
   {"op": "update", "path": "receipts/r1", "patch": {"ext": {"steward": {"merged_from": "receipts/r2"}}}},
   {"op": "delete", "path": "receipts/r2"}
 ]}

POST /v1/proposals
{"kind": "app_install", "title": "Install Chores", "files": {"manifest.json": "<base64>", ...}}
```

- The hub validates a proposal when it's made and stores a **preview**: the
  install screen's permission list, or every record before and after.
  Nothing changes yet. Admins get a note in their feed.
- `POST /v1/proposals/{id}:approve` applies it through the normal checks.
  If any change fails, the earlier ones are undone and it's marked `failed`.
- `POST /v1/proposals/{id}:revert` undoes an applied proposal. It refuses
  if someone changed those records since. Undoing a first install
  uninstalls the app (keeping data); undoing an upgrade rolls back.
- `:reject` takes an optional `reason`. The proposer can also withdraw.
- Members can propose app installs only. A proposer can only touch records
  it can read.

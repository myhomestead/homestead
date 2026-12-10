# Homestead architecture

Status: active architecture. Everything listed below is built in this repo unless marked otherwise.

## Words

Families see "your Homestead," "invite" and "front door." Code, docs and the
API say "hub" and "relay."

| Concept | In code and docs | In the app |
| --- | --- | --- |
| The whole system | hub | Your Homestead |
| Guest access | share, surface | An invite |
| Remote access through the relay | relay | Front door |
| Local only | local mode | Only at home: front door closed |

## Parts

1. **Hub.** A background service on a Mac, Linux, or Windows computer. It holds
   the family SQLite database (with FTS5 global search), manages dynamic
   collections, bindings, and lazy bidirectional schema lenses, runs sandboxed
   QuickJS handlers and OXC-transpiled React/TSX app pages, routes the
   Universal Household Inbox and one-way Source pipelines, serves the embedded
   React admin console, and exposes the HTTP and MCP APIs. A native SwiftUI
   menu-bar app (`desktop-macos/`) wraps it on macOS.
2. **Front door (Cloudflare Tunnel or Relay).** Optional. The hub dials out
   through a free Cloudflare Tunnel (`cloudflared`) or an optional self-hosted
   end-to-end encrypted relay (`homestead-relay`, see `docs/frontdoor.md`), so
   nothing opens an inbound port on your router. Home Wi-Fi (`.local` mDNS) and
   Tailscale (Beta) are also supported.
3. **Apps & Sources.** Bundled web apps hosted on zero-network isolated origins
   on the hub (a `manifest.json`, live on-disk source files in a
   user-configurable Apps folder with auto-provisioned Agent Skills, sandboxed
   QuickJS handlers), one-way ingestion Source plugins (`sources/`, see
   `docs/ingestion.md`), and the `homestead-client` native SDK for future
   phone/desktop apps (`docs/native-apps.md`, `docs/native-library.md`).
4. **Surfaces.** Small read-only snapshot views shared with guests by expiring
   invite link.

## Data model

- One SQLite database. `records` holds each resource, with its declared fields
  and app extensions as JSON.
- **Platform primitives only.** Homestead defines only two built-in data
  primitives:
  - **`people`** (identity, roles, passkeys, invites, sharing), seeded as the
    sole built-in record collection in `crates/core/src/schema.rs`.
  - **`blobs`** (content-addressed files stored beside the database).
  - There are **no hardcoded domain types** and **no starter schema templates**.
- **Dynamic app-defined collections (`collections` table).** Every app declares
  the collections it needs (`schema_version` + `collections` in `manifest.json`
  for bundled apps, or in `POST /oauth/register` / `AppConfig` for native apps).
  Supported field kinds are `string`, `enum`, `number`, `bool`, `timestamp`,
  `money`, `reference`, `array`, and `object`. Admins can also register
  collections via `POST /v1/types`.
- **App-local names & bindings (`app_collection_bindings` + `app_schemas`).**
  Apps talk to Homestead using their own declared collection and field names.
  The hub maps `(app_id, app_collection, schema_version)` to a household
  `target_collection` with optional `field_map`, CEL `filter`, and create
  `defaults`. Unmapped app-local fields spill over cleanly into
  `ext.<app_namespace>`. Translation happens transparently at the API boundary
  across CRUD endpoints, `GET /v1/changes`, QuickJS `homestead.records.*`, and
  record triggers.
- **Two-tier schema evolution (`POST /v1/apps/{id}:syncSchema`).**
  - **Additive changes** (new optional field, new enum value, relaxing
    `required`, updated description, non-colliding new collection) apply
    automatically, logging `schema.auto_evolve` and keeping prior-version
    bindings intact so mixed-version devices coexist via
    `X-Homestead-Schema-Version`.
  - **Breaking changes** (changing a field kind, adding a required field,
    removing/renaming a field, or colliding collection) open a
    `schema_migration` Proposal for admin/agent review while older app versions
    continue working undisturbed.
- **One set of data for now.** Every record has an `owner`, and for now it is
  always `household`: everyone in the family (and every app, within its
  permissions) works on the same records. Visibility rules for per-person
  records are already in place.
- **`changes`** is an append-only log with a snapshot after every write. Every
  write goes through `Store`, providing revisions, history, undo, sync cursors
  and the audit trail.
- **`links`** stores typed cross-collection relationships, such as
  `receipts/rc1 —paid_by→ transactions/tx1`, accessible to Bridge handlers via
  `homestead.links.{create,list,delete}`.
- Timestamps are stored as canonical UTC RFC 3339 strings, so comparing them
  as text orders them correctly.

## Sign-in and access

Callers are people or apps. Each sends a bearer token. Only SHA-256 hashes
of tokens are stored.

| Caller | How they get a token | Lifetime | What they can do |
| --- | --- | --- | --- |
| First admin | `homestead:setup` with the one-time setup code the hub prints | 1 hour, enough to add a passkey | Everything |
| Admin or member | Passkey sign-in (WebAuthn, via `webauthn-rs`) | 30 days past last use | All records. Admins also run the Homestead; members can't change `people` |
| Guest | Their device claims an invite link | 90 days past last use | Shared surfaces only (never raw records) |
| Bundled app | Installed by an admin (or via approved proposal); pages mint 12-hour page tokens | Until uninstalled/revoked | Household records in the collections its scopes name, translated through its bindings |
| Phone or web app | Someone approves an OAuth sign-in; an admin allows the app once for the family (`docs/native-apps.md`) | 1-hour access tokens, rotating 30-day refresh tokens | What the app was allowed, never more than the person who connected it |
| Agent (or the CLI) | An admin or member approves an OAuth 2.1 sign-in (`docs/agents.md`) | 1-hour access tokens, rotating 30-day refresh tokens | Persistent per-collection Read / Direct Write / Propose Only grants, global FTS5 search, optional `read_blob`, plus sandboxed App Builder & meshing tools |

- Records owned by someone a caller can't see answer "not found," so their
  existence doesn't leak.
- Invites work on up to 3 devices (configurable, 1 to 10) for 24 hours after
  they're made. The secret sits after `#` in the link, so browsers never send
  it to a server.
- The change log records the caller's path (`people/alex`, `apps/finance`)
  as the actor of every write.
- Setup, sign-in and invite claims are rate limited (10 tries per 10 minutes
  per key, in memory).
- The last admin can't be demoted or deleted.
- Every sign-in and access change is logged in `auth_events`
  (`GET /v1/auth-events`, admins only).

## Files

- Uploads go to `POST /v1/blobs` as the raw body. They're stored beside the
  database (`<db>.files/`) under their SHA-256 hash, so the same bytes are
  stored once. Re-uploading the same file for the same owner returns the
  existing blob.
- Records point at files by path (`"blob": "blobs/b3f9…"`).
- Blobs have owners and follow the same visibility rules as records. Apps need
  a `blobs:read` or `blobs:write` scope.
- Downloads (`GET /v1/blobs/{id}:download`) send `nosniff` and a sandboxing
  CSP. Anything other than common images, PDFs, plain text and media comes
  back as an attachment, so an uploaded web page can't run on the hub's
  origin.
- Limit: 200 MB per file.

## API conventions

Follows AEP (<https://aep.dev>):

- Resource paths like `grocery_items/gr8f3k2m9q`. IDs are lowercase, start
  with a letter and are at most 63 characters (AEP-122). Generated IDs are a
  two-letter prefix plus 8 random characters. No UUIDs or ULIDs.
- The owner is a field, not part of the path, because IDs can't change.
- Updates are `PATCH` with JSON Merge Patch (AEP-134). ETags look like `"r3"`
  and are checked against `If-Match` (AEP-154).
- List requests take `max_page_size`, `page_token`, `filter` and `order_by`
  (AEP-132, AEP-158). Filters are a documented subset of CEL (AEP-160): see
  `crates/core/src/filter.rs`.
- Delete is soft, and undelete is a custom method (AEP-164, AEP-136).
- Revisions are listed at `{path}/revisions` (AEP-162).
- Errors are RFC 9457 problem details.

## Decisions

| Topic | Decision |
| --- | --- |
| First customer | Technical household admins & builders running a private household OS + AI backend |
| Stack | Rust core & hub, SwiftUI macOS menu-bar app, SQLite (+ FTS5), React + Tailwind + shadcn/ui console & runtime, OXC TSX transpiler, QuickJS handlers |
| Data schemas | Platform primitives (`people`, `blobs`) only; apps declare schemas; bindings, lazy bidirectional lenses & agents mesh them |
| Native sign-in | Zero website required; schemas travel inside OAuth dynamic registration |
| Remote access | Home Wi-Fi (`.local`), Cloudflare Tunnel (free front door), Tailscale (Beta), or optional self-hosted E2E relay |
| Notifications | Copied links by default, optional SMTP email |
| App installs | Admins approve installs, native apps, and proposals |
| Recovery | The admin holds the recovery key |
| App code | The hub signs app bundles with Ed25519; pages run on isolated origins |

## Related docs

- `docs/apps.md` — bundled app manifests, dynamic schemas, QuickJS handlers, Web SDK, UI kit, bridges, and HTTP API reference.
- `docs/building.md` — concise agent guide for building and meshing apps.
- `docs/agents.md` — MCP server, OAuth, and meshing tools.
- `docs/native-apps.md` & `docs/native-library.md` — native mobile/desktop apps and `homestead-client` (UniFFI Swift/Kotlin).
- `docs/frontdoor.md`, `docs/steward.md`, `docs/backups.md` — remote access, generic schema-driven steward, and encrypted backups.

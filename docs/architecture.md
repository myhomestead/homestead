# Homestead2 architecture

Status: active architecture. Everything listed below is built in this repo unless marked otherwise.

## Words

Families see "your Homestead," "invite" and "front door." Code, docs and the
API say "hub" and "relay."

| Concept | In code and docs | In the app |
| --- | --- | --- |
| The whole system | hub | Your Homestead |
| Guest access | share, surface | An invite |
| Remote access through a tunnel or relay | front door, relay | Front door |
| Local only | local mode | At Home Only |

## Parts

1. **Server (`crates/homebase-server` + `crates/homestead-apps`, embedded in `homestead` and `homebase`).** A background service on a Mac, Windows, or Linux
   computer. It holds the household SQLite database, manages dynamic
   collections, runs zero-network QuickJS handlers, serves isolated offline-first
   web apps and the React admin console, and exposes the AEP HTTP and MCP APIs.
   A native SwiftUI menu-bar app (`desktop-macos/`) wraps it on macOS.
2. **Remote access ("front door").** Optional. Supports:
   - **End-to-end encrypted Relay (`crates/relay`):** the hub dials out to a
     relay server and terminates TLS on the home computer (SNI splicing; the
     relay sees only ciphertext).
   - **Cloudflare Tunnel:** free public HTTPS on your own domain via managed
     `cloudflared`.
   - **Tailscale:** 1-click private HTTPS over your Tailnet.
   - **Home Wi-Fi:** local network access with QR code and 6-digit pairing.
3. **Bundled web apps (`examples/`, `registry/`).** Self-contained web apps
   hosted on isolated per-app origins on the hub: a `manifest.json`, live
   on-disk source files in a user-configurable Apps folder (with auto-provisioned
   Agent Skills and TypeScript definitions), zero-build Rust TSX/TS compilation
   via OXC, offline-first Web SDK + service workers, and sandboxed QuickJS
   handlers.
4. **Surfaces.** Small snapshot views shared with guests by invite link (for
   example, sharing a curated document packet with an accountant or relative).

## Data model

- One SQLite database (`crates/core`). `records` holds each resource, with its
  declared fields and per-app `ext.<app>` extensions as JSON.
- **Platform primitives only.** Homestead defines only two built-in data
  primitives:
  - **`people`** (identity, roles, passkeys, invites, sharing), seeded as the
    sole built-in record collection in `crates/core/src/schema.rs`.
  - **`blobs`** (content-addressed files stored beside the database, with
    `blobs:inspect` metadata/text extraction).
  - There are **no hardcoded domain types** and **no starter schema templates**.
- **Dynamic app-defined collections (`collections` table).** Every app declares
  the collections it needs in `manifest.json`. Supported field kinds are
  `string`, `enum`, `number`, `bool`, `timestamp`, `money`, `reference`,
  `array`, and `object`. Admins can also register collections via
  `POST /v1/types`.
- **Direct provisioning & additive schema merge.** When an app is installed or
  upgraded (`POST /v1/apps:install`), new collections are created directly. If
  a declared collection already exists, compatible optional fields and enum
  values are merged additively without breaking existing data. App-specific
  annotations on another app's collection live under `ext.<app_namespace>`.
- **Full-text & hybrid search.** SQLite FTS5 indexes household records across
  collections for instant global search (`GET /v1/search` and MCP
  `search_records`).
- **One set of data for now.** Every record has an `owner`, currently
  `"household"`: everyone in the family (and every app, within its permissions)
  works on the same records. Visibility rules for per-person records are built
  into `Store`.
- **`changes`** is an append-only log with a snapshot after every write. Every
  write goes through `Store`, providing revisions, history, 1-click app Undo
  (`POST /v1/apps/{id}:undoChanges`), live sync cursors (`/v1/changes`), and
  the audit trail.
- **`links`** stores typed cross-collection relationships, such as
  `receipts/rc1 —from_document→ documents/do1`, accessible to handlers via
  `homestead.links.{create,list,delete}` and to MCP via `list_links`.
- Timestamps are stored as canonical UTC RFC 3339 strings, so comparing them
  as text orders them correctly.

## Sign-in and access

Callers are people, installed web apps, or MCP assistants. Each sends a bearer
token; only SHA-256 hashes of tokens are stored.

| Caller | How they get a token | Lifetime | What they can do |
| --- | --- | --- | --- |
| First admin | `homestead:setup` with the one-time setup code the hub prints | 1 hour, enough to add a passkey | Everything |
| Admin or member | Passkey sign-in (WebAuthn, via `webauthn-rs`), QR invite, or local desktop session | 30 days past last use | All household records. Admins also manage apps, people, backups, and settings; members can't change `people` |
| Guest | Their device claims an invite link | 90 days past last use | Shared surfaces only (never raw records) |
| Bundled app | Installed by an admin; pages mint 12-hour page tokens | Until uninstalled/revoked | Household records in the collections its scopes name, plus its own `ext.<app>` |
| AI Assistant / CLI (OAuth 2.1) | An admin or member approves an OAuth sign-in (`docs/agents.md`) | 1-hour access tokens, rotating 30-day refresh tokens | Per-collection read/write grants, optional `blobs:read`, and sandboxed App Builder tools (`sandboxes:write`, `schema:read`) |

- Records owned by someone a caller can't see answer "not found," so their
  existence doesn't leak.
- Invites work on up to 3 devices (configurable, 1 to 10) for 24 hours after
  they're made. The secret sits after `#` in the link, so browsers never send
  it to a server.
- The change log records the caller's path (`people/alex`, `apps/documents`)
  as the actor of every write.
- Setup, sign-in, and invite claims are rate limited (10 tries per 10 minutes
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
- `GET /v1/blobs/{id}:inspect` extracts safe metadata and bounded text previews
  (for PDFs, text, and markdown) so apps like Documents can classify files
  without leaving the sandbox.
- Downloads (`GET /v1/blobs/{id}:download`) send `nosniff` and a sandboxing
  CSP. Anything other than common images, PDFs, plain text, and media comes
  back as an attachment, so an uploaded web page can't run on the hub's origin.
- Limit: 200 MB per file.

## API conventions

Follows AEP (<https://aep.dev>):

- Resource paths like `grocery_items/gr8f3k2m9q`. IDs are lowercase, start
  with a letter, and are at most 63 characters (AEP-122). Generated IDs are a
  two-letter prefix plus 8 random characters. No UUIDs or ULIDs.
- The owner is a field, not part of the path, because IDs can't change.
- Updates are `PATCH` with JSON Merge Patch (AEP-134). ETags look like `"r3"`
  and are checked against `If-Match` (AEP-154).
- List requests take `max_page_size`, `page_token`, `filter`, and `order_by`
  (AEP-132, AEP-158). Filters are a documented subset of CEL (AEP-160): see
  `crates/core/src/filter.rs`.
- Delete is soft, and undelete is a custom method (AEP-164, AEP-136).
- Revisions are listed at `{path}/revisions` (AEP-162).
- Errors are RFC 9457 problem details.

## Decisions

| Topic | Decision |
| --- | --- |
| Product focus | Private personal backend and sandboxed app platform for household apps |
| Stack | Rust core & hub, SwiftUI macOS menu-bar app, SQLite + FTS5, React console, offline-first Web SDK, QuickJS handlers |
| Data schemas | Platform primitives (`people`, `blobs`) only; apps declare `collections` directly and extend safely via additive fields + `ext.<app>` |
| Remote access | Home Wi-Fi, E2E Encrypted Relay (`crates/relay`), Cloudflare Tunnel, or 1-click Tailscale |
| App security | Zero-network QuickJS handlers, isolated per-app origins with strict CSP, static install/CI review, Ed25519 bundle signatures, and 1-click Undo |
| Recovery | Admin holds the emergency recovery key (Argon2id + XChaCha20-Poly1305 encrypted deduplicated backups) |

## Related docs

- `docs/apps.md` — bundled app manifests, dynamic collections, QuickJS handlers, offline Web SDK, UI kit, surfaces, sandboxes, and HTTP API reference.
- `docs/building.md` — concise agent guide for building and previewing apps in sandboxes.
- `docs/agents.md` — MCP server, OAuth 2.1, and 22 focused Assistant & App Builder tools.
- `docs/app-ai-service.md` — local-first `homestead.ai` service and privacy locks.
- `docs/app-registry-and-security.md` — GitHub app registry, supply-chain pinning, static security review, and 1-click Undo.
- `docs/frontdoor.md` & `docs/backups.md` — remote access options and encrypted deduplicated backups.

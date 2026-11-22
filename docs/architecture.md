# Homestead2 architecture

Status: first draft, November 2026. "Built" marks what exists in this repo.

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

1. **Hub (built: data store and API).** A background service on a Mac,
   Windows or Linux computer. It holds the family database, runs apps and
   serves the API. A small Tauri menu-bar app sits on top (not built yet).
2. **Relay, the "front door" (not built).** Optional. The hub dials out to it,
   so nothing connects into the house. It forwards guest visits, caches
   encrypted content for when the hub is offline, and sends push
   notifications. It only ever sees encrypted data.
3. **Apps (not built).** Web apps hosted on the hub (a manifest, static
   files, sandboxed WASM handlers), native apps that use the hub as their
   backend, and external self-hosted apps such as Immich.
4. **Surfaces (not built).** Small views shared with guests by invite link.

## Data model (built)

- One SQLite database. `records` holds each resource, with its core fields
  and app extensions as JSON.
- **Core types** are defined in `crates/core/src/schema.rs`: person, photo,
  event, receipt, transaction, place, document. A record's top level holds
  only its type's fields. App-specific fields go under `ext.<app namespace>`.
- **Owner** on every record: `household` or `people/<id>`. That leaves room
  for personal apps later without a migration.
- **`changes`** is an append-only log with a snapshot after every write. It
  provides revisions, history, undo, sync cursors and the audit trail.
- **`links`** stores typed relationships, such as
  `receipts/rc1 —paid_by→ transactions/tx1`.
- Timestamps are stored as canonical UTC RFC 3339 strings, so comparing them
  as text orders them correctly.

## API conventions (built)

Follows AEP (<https://aep.dev>):

- Resource paths like `receipts/rc8f3k2m9q`. IDs are lowercase, start with a
  letter and are at most 63 characters (AEP-122). Generated IDs are a
  two-letter prefix plus 8 random characters. No UUIDs or ULIDs.
- The owner is a field, not part of the path, because IDs can't change.
- Updates are `PATCH` with JSON Merge Patch (AEP-134). ETags look like
  `"r3"` and are checked against `If-Match` (AEP-154).
- List requests take `max_page_size`, `page_token`, `filter` and `order_by`
  (AEP-132, AEP-158). Filters are a documented subset of CEL (AEP-160): see
  `crates/core/src/filter.rs`.
- Delete is soft, and undelete is a custom method (AEP-164, AEP-136).
- Revisions are listed at `{path}/revisions` (AEP-162).
- Errors are RFC 9457 problem details. **To check:** confirm this matches
  AEP-193.

## Decisions so far

| Topic | Decision |
| --- | --- |
| First customer | Families who aren't technical |
| Stack | Rust core, Tauri UI, SQLite. The WASM runtime is an implementation detail |
| Remote access | Local only, local + Tailscale, or local + relay. The relay is optional |
| Notifications | Copied links by default |
| App installs (v1) | Admins only |
| Recovery | The admin holds the recovery key |
| App code | The hub signs app bundles, and a service worker checks them in the browser |

## Next

1. Authentication: admin passkeys, app tokens with scopes, guest device claims
2. Blob storage for photos and documents (stored by content hash)
3. The menu-bar app (Tauri) and the setup flow
4. Surfaces and invite links, then the relay
5. App manifests and the WASM handler runtime
6. An MCP server for builder agents, possibly generated from the AEP surface
7. The steward and proposals (`proposals/{id}:approve`)

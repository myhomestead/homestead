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
  event, receipt, transaction, place, document, task. A record's top level holds
  only its type's fields. App-specific fields go under `ext.<app namespace>`.
- **Owner** on every record: `household` or `people/<id>`. That leaves room
  for personal apps later without a migration.
- **`changes`** is an append-only log with a snapshot after every write. It
  provides revisions, history, undo, sync cursors and the audit trail.
- **`links`** stores typed relationships, such as
  `receipts/rc1 —paid_by→ transactions/tx1`.
- Timestamps are stored as canonical UTC RFC 3339 strings, so comparing them
  as text orders them correctly.

## Sign-in and access (built)

Callers are people or apps. Each sends a bearer token. Only SHA-256 hashes
of tokens are stored.

| Caller | How they get a token | Lifetime | What they can do |
| --- | --- | --- | --- |
| First admin | `homestead:setup` with the one-time setup code the hub prints | 1 hour, enough to add a passkey | Everything |
| Admin or member | Passkey sign-in (WebAuthn, via `webauthn-rs`) | 30 days past last use | Household records, their own, and those of people they look after. Admins also run the Homestead (people, apps, settings); members can't change `people` |
| Guest | Their device claims an invite link | 90 days past last use | No records yet. Shared pages come later |
| App | An admin creates the app with scopes and issues a token | Until revoked | Household records in the collections its scopes name, such as `receipts:read` |
| Agent (or the CLI) | An admin or member approves an OAuth sign-in (`docs/agents.md`) | 1-hour access tokens, renewed with rotating refresh tokens; the connection lapses after 30 days unused | Build in sandboxes and propose; read collections only during a time-limited grant the approver chose |

- **Personal records are private, even from admins.** A person's records
  (`owner: people/<id>`) are seen only by them and by the people listed in
  their `guardians` field, which only admins set (for children). The rule
  covers lists, single records, the change feed, files, app exports and the
  steward, which only looks at household records. An admin can't let an app
  into another adult's records either; only the person or a guardian can.
- **Personal apps** belong to one person and see only their records; they
  don't need an admin (`docs/apps.md`). Apps that use household records
  still do.
- This is enforced by the hub, not by encryption. Whoever holds the recovery
  key, or the computer the hub runs on, can still read everything.
- Records owned by someone a caller can't see answer "not found," so their
  existence doesn't leak.
- Invites work on up to 3 devices (configurable, 1 to 10) for 24 hours after
  they're made. After that the guest asks for a new link. The secret sits
  after `#` in the link, so browsers never send it to a server.
- The change log records the caller's path (`people/alex`, `apps/finance`)
  as the actor of every write.
- Passkeys are bound to the hub's origin (`--origin`, default
  `http://localhost:8787`). Reaching the hub through the relay will need its
  origin handled, probably with a passkey per origin or a related-origins
  setup.

- Setup, sign-in and invite claims are rate limited (10 tries per 10
  minutes per key, in memory).
- The last admin can't be demoted or deleted.
- Every sign-in and access change is logged in `auth_events`
  (`GET /v1/auth-events`, admins only).

- Admins can add a passkey for someone who has none yet, or for people they
  look after. They can still add one for another adult, to help them back
  in after losing theirs, but that person gets a message saying who did it.

Known gaps:
- An admin could still add a passkey for another adult and sign in as them
  before that person sees the message. Closing this needs recovery that
  doesn't go through an admin.

## Files (built)

- Uploads go to `POST /v1/blobs?owner=` as the raw body. They're stored
  beside the database (`<db>.files/`) under their SHA-256 hash, so the same
  bytes are stored once. Re-uploading the same file for the same owner
  returns the existing blob.
- Records point at files by path (`"blob": "blobs/b3f9…"`). Photos,
  documents and receipt attachments use this.
- Blobs have owners and follow the same visibility rules as records. Apps
  need a `blobs:read` or `blobs:write` scope.
- Downloads (`GET /v1/blobs/{id}:download`) send `nosniff` and a sandboxing
  CSP. Anything other than common images, PDFs, plain text and media comes
  back as an attachment, so an uploaded web page can't run on the hub's
  origin.
- Limit: 200 MB per file. Thumbnails aren't built yet.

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

## Built since

App bundles with signing, versions and rollback; the QuickJS handler
runtime with triggers, schedules, retries and app state; app pages on their
own origins with page tokens and the page SDK; shares, the invite page and
cookie sessions; the notification outbox; sandboxes; proposals; and the MCP
server for builder agents. `docs/apps.md` is the guide. Agents and the CLI
sign in with OAuth (`docs/agents.md`).

## Next

Everything on the first task list is built: the console, the desktop app
(`desktop/`), the front door (`docs/frontdoor.md`), the steward
(`docs/steward.md`), and backups, recovery and sync (`docs/backups.md`).
Each doc ends with what isn't done yet.

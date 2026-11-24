# Homestead2

Your family's apps and data, kept at home.

Homestead2 runs on a computer in your house. It keeps your family's data in one
place, runs personal apps (ready-made from the registry or built with an AI
assistant), and lets the people you choose use them. Relatives can open an
invite without installing anything, as long as you open the front door.

## Get started

### Option 1: Desktop app (recommended for families)

Download the native installer for macOS (`.dmg`), Windows (`.msi`/`.exe`), or
Linux (`.AppImage`/`.deb`) from **GitHub Releases**, or build it from
[`desktop/`](desktop/README.md).

On first launch, Homestead opens a guided setup wizard in a window—already
signed in on your computer—to name your Homestead, pick starter apps, connect
your phone on home Wi-Fi, and set up daily encrypted backups with a recovery
key.

### Option 2: Run the hub from source

```sh
cargo run -p homestead-hub -- --db homestead.db --listen 0.0.0.0:8787
```

On first run it prints a one-time setup link. Open it in your browser to run
the guided setup wizard. (Use `--listen 127.0.0.1:8787` if you don't want
phones on your home Wi-Fi to reach it.)

## Make an app

You can build apps right in the console's **App Studio**, over MCP with an AI
assistant (see [docs/agents.md](docs/agents.md)), or with the developer CLI:

```sh
cargo install --path crates/cli           # puts `homestead` on your PATH
homestead login --hub http://localhost:8787
homestead new chores && cd chores         # starter page, handler, schema and manifest
homestead dev                             # runs in a sandbox, reinstalling on save
homestead run hello                       # runs a handler there
homestead deploy                          # installs it (admins), or proposes it (agents)
```

The full app guide is [docs/apps.md](docs/apps.md).

## Layout

| Path | What it is |
| --- | --- |
| `crates/core` | The data store: SQLite, dynamic app-defined collections, revisions, soft delete, CEL filters |
| `crates/hub` | `homestead-hub`: the API, sign-in, app runtime, AI service, sharing, sandboxes, proposals, MCP, and the console at `/` |
| `desktop` | The desktop app (Tauri): runs the hub with a tray icon, Wi-Fi discovery, and opens the console ([`desktop/README.md`](desktop/README.md)) |
| `crates/relay` | `homestead-relay`, the front door: reach a Homestead from anywhere without the relay reading traffic ([`docs/frontdoor.md`](docs/frontdoor.md)) |
| `crates/cli` | `homestead`, the developer CLI |
| `examples` | Working example apps (`grocery-list`, `receipts`, `receipt-tagger`, `documents`) |
| `registry` | Community app registry index and manifests ([`registry/README.md`](registry/README.md)) |
| `sdk/js` | The JavaScript SDK, shared UI kit, and types for app pages and handlers |
| `clients/` | Native client library (`homestead-client`) with Swift and Kotlin bindings ([`docs/native-library.md`](docs/native-library.md)) |
| `integrations/claude-code` | Claude Code plugin: `/plugin marketplace add rambleraptor/homestead2`, then `/plugin install homestead@homestead` |
| `docs/` | Architecture, app development, front door, backups, AI service, and native app guides |

## Docs

- [Architecture](docs/architecture.md) — how the pieces fit together
- [Building apps](docs/apps.md) & [App schemas and SDK](docs/app-schemas-and-sdk.md)
- [AI agents & MCP](docs/agents.md) & [App AI service](docs/app-ai-service.md)
- [Front door (remote access)](docs/frontdoor.md)
- [Backups & recovery](docs/backups.md)
- [App registry & security](docs/app-registry-and-security.md)
- [Native apps](docs/native-apps.md) & [Native client library](docs/native-library.md)

## Quick API walkthrough

After starting `homestead-hub`, you can also complete setup and interact with
the API directly:

```sh
TOKEN=$(curl -s -X POST localhost:8787/v1/homestead:setup \
  -H 'content-type: application/json' \
  -d '{"setup_code":"<code>","homestead_name":"Ellis Homestead",
       "admin_id":"alex","display_name":"Alex"}' | jq -r .token)

# Install a starter app (which registers its own collections, e.g. grocery_items)
curl -X POST localhost:8787/v1/apps:installExample \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"id":"grocery-list"}'

# Create a record in that collection
curl -X POST 'localhost:8787/v1/grocery_items?id=milk' \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"item":"Milk","aisle":"Dairy","checked":false}'

# Search with a CEL filter
curl -G localhost:8787/v1/grocery_items -H "authorization: Bearer $TOKEN" \
  --data-urlencode 'filter=aisle == "Dairy"'

# History, soft delete, and restore
curl localhost:8787/v1/grocery_items/milk/revisions -H "authorization: Bearer $TOKEN"
curl -X DELETE localhost:8787/v1/grocery_items/milk -H "authorization: Bearer $TOKEN"
curl -X POST localhost:8787/v1/grocery_items/milk:undelete -H "authorization: Bearer $TOKEN"
```

## Test

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

## API

The API follows the [AEP](https://aep.dev) standard.

| Method | Route |
| --- | --- |
| List | `GET /v1/{collection}?filter=&order_by=&max_page_size=&page_token=&show_deleted=` |
| Create | `POST /v1/{collection}?id=` |
| Get | `GET /v1/{collection}/{id}` |
| Update | `PATCH /v1/{collection}/{id}`, JSON Merge Patch, optional `If-Match` |
| Delete | `DELETE /v1/{collection}/{id}`, soft |
| Undelete | `POST /v1/{collection}/{id}:undelete` |
| Revisions | `GET /v1/{collection}/{id}/revisions` |
| Types | `GET /v1/types` |

Sign-in and access (see `crates/hub/src/auth.rs`):

| What | Route |
| --- | --- |
| Setup state | `GET /v1/homestead` |
| First-run setup | `POST /v1/homestead:setup` |
| Add a passkey | `POST /v1/people/{id}:startPasskeyRegistration`, then `:finishPasskeyRegistration` |
| Sign in | `POST /v1/sessions:startPasskeySignIn`, then `sessions:finishPasskeySignIn` |
| Sign out, who am I | `POST /v1/sessions:signOut`, `GET /v1/sessions/current` |
| Apps and their tokens | `/v1/apps`, `POST /v1/apps/{id}:issueToken` |
| Invites | `/v1/invites`, `POST /v1/invites/{id}:claim` |
| Devices and passkeys | `/v1/people/{id}/devices`, `/v1/people/{id}/passkeys` |
| Revoke all access | `POST /v1/people/{id}:revokeAllAccess` |

Files:

| What | Route |
| --- | --- |
| Upload | `POST /v1/blobs?owner=` with the raw file and its `Content-Type` |
| List, metadata | `GET /v1/blobs`, `GET /v1/blobs/{id}` |
| Download | `GET /v1/blobs/{id}:download` |
| Delete | `DELETE /v1/blobs/{id}` |

Send tokens as `Authorization: Bearer <token>`.

Built-in platform resources are `people` and `blobs`; apps declare their own
collections dynamically in `manifest.json`. Errors are RFC 9457 problem
details.

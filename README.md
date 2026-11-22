# Homestead2

Your family's apps and data, kept at home.

Homestead2 runs on a computer in your house. It keeps the family's data in one
place, runs personal apps (usually built by an AI agent), and lets the people
you choose use them. Relatives can open an invite without installing
anything, as long as you open the front door.

This repo is early. Today it has the core data store, its API and sign-in.
The desktop app, the relay ("front door"), sharing and agents come next. See
[docs/architecture.md](docs/architecture.md) for the design.

## Make an app

```sh
cargo install --path crates/cli        # puts `homestead` on your PATH
homestead login --hub http://localhost:8787 --token <admin or builder token>
homestead new chores && cd chores      # a starter page, handler and manifest
homestead dev                          # runs it in a sandbox with sample data, reinstalling on save
homestead run hello                    # runs a handler there
homestead deploy                       # installs it (admins), or proposes it (agents)
```

Agents do the same over MCP; see [docs/agents.md](docs/agents.md). The full
app guide is [docs/apps.md](docs/apps.md).

## Layout

| Path | What it is |
| --- | --- |
| `crates/core` | The data store: SQLite, v1 core types, revisions, soft delete, CEL filters |
| `crates/hub` | `homestead-hub`: the API, sign-in, app runtime, sharing, sandboxes, proposals, MCP, and the console at `/` |
| `examples` | Working example apps agents start from; tested in a sandbox |
| `integrations/claude-code` | The Claude Code plugin: `/plugin marketplace add rambleraptor/homestead2`, then `/plugin install homestead@homestead` |
| `clients/` | The native library for phone, desktop and web apps (`homestead-client`, with Swift and Kotlin bindings): `docs/native-library.md` |
| `desktop` | The desktop app (Tauri): runs the hub with a tray icon and opens the console. Its own workspace; see `desktop/README.md` |
| `crates/relay` | `homestead-relay`, the front door: reach a Homestead from anywhere without the relay reading traffic (`docs/frontdoor.md`) |
| `crates/cli` | `homestead`, the developer CLI |
| `sdk/js` | The JavaScript SDK for app pages, and types for handlers |
| `docs/` | Architecture and decisions |

## Run it

```sh
cargo run -p homestead-hub -- --db homestead.db --listen 127.0.0.1:8787
```

On first run it prints a one-time setup code and a link to the console that
sets it up in the browser. Or, by hand: use the code to name the Homestead
and create the first admin. You get back a short session (1 hour) for adding
a passkey:

```sh
TOKEN=$(curl -s -X POST localhost:8787/v1/homestead:setup \
  -H 'content-type: application/json' \
  -d '{"setup_code":"<code>","homestead_name":"Ellis Homestead",
       "admin_id":"alex","display_name":"Alex"}' | jq -r .token)

# Give an app its own scoped token
curl -X POST 'localhost:8787/v1/apps?id=shopping' -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"display_name":"Shopping","scopes":["receipts:write"]}'
APP=$(curl -s -X POST localhost:8787/v1/apps/shopping:issueToken \
  -H "authorization: Bearer $TOKEN" | jq -r .token)

# The app creates a receipt
curl -X POST 'localhost:8787/v1/receipts?id=costco-oct-9' -H "authorization: Bearer $APP" \
  -H 'content-type: application/json' \
  -d '{"merchant":"Costco","purchase_time":"2026-10-09T10:30:00-07:00",
       "total":{"amount":412.88,"currency_code":"USD"},
       "ext":{"shopping":{"list":"Weekly groceries"}}}'

# Change it, guarded by the ETag
curl -X PATCH localhost:8787/v1/receipts/costco-oct-9 -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/merge-patch+json' -H 'if-match: "r1"' \
  -d '{"ext":{"finance":{"category":"Groceries"}}}'

# Search with a CEL filter
curl -G localhost:8787/v1/receipts -H "authorization: Bearer $TOKEN" \
  --data-urlencode 'filter=merchant == "Costco" && total.amount > 100' \
  --data-urlencode 'order_by=-purchase_time'

# History, delete and restore
curl localhost:8787/v1/receipts/costco-oct-9/revisions -H "authorization: Bearer $TOKEN"
curl -X DELETE localhost:8787/v1/receipts/costco-oct-9 -H "authorization: Bearer $TOKEN"
curl -X POST localhost:8787/v1/receipts/costco-oct-9:undelete -H "authorization: Bearer $TOKEN"
```

Passkeys need a browser or the desktop app. The tests in
`crates/hub/tests/api.rs` run the whole flow with a software passkey.

## Test

```sh
cargo test
cargo clippy --all-targets
```

## API

The API follows the [AEP](https://aep.dev) standard, so AEP's own CLI,
Terraform provider and MCP server should work with it. That last point is
still to be tested.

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

Collections: `people`, `photos`, `events`, `receipts`, `transactions`,
`places`, `documents`. Errors are RFC 9457 problem details.

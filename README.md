# Homestead2

Your family's apps and data, kept at home.

Homestead2 runs on a computer in your house. It keeps the family's data in one
place, runs personal apps (usually built by an AI agent), and lets the people
you choose use them. Relatives can open an invite without installing
anything, as long as you open the front door.

This repo is early. Today it has the core data store and its API. The desktop
app, the relay ("front door"), sharing and agents come next. See
[docs/architecture.md](docs/architecture.md) for the design.

## Layout

| Path | What it is |
| --- | --- |
| `crates/core` | The data store: SQLite, v1 core types, revisions, soft delete, CEL filters |
| `crates/hub` | `homestead-hub`, which serves the API over the store |
| `docs/` | Architecture and decisions |

## Run it

```sh
cargo run -p homestead-hub -- --db homestead.db --listen 127.0.0.1:8787
```

Then try it:

```sh
# Create a receipt with a chosen ID
curl -X POST 'localhost:8787/v1/receipts?id=costco-oct-9' \
  -H 'content-type: application/json' \
  -H 'x-homestead-actor: shopping' \
  -d '{"merchant":"Costco","purchase_time":"2026-10-09T10:30:00-07:00",
       "total":{"amount":412.88,"currency_code":"USD"},
       "ext":{"shopping":{"list":"Weekly groceries"}}}'

# Add a field from another app, guarded by the ETag
curl -X PATCH localhost:8787/v1/receipts/costco-oct-9 \
  -H 'content-type: application/merge-patch+json' -H 'if-match: "r1"' \
  -H 'x-homestead-actor: finance' \
  -d '{"ext":{"finance":{"category":"Groceries"}}}'

# Search with a CEL filter
curl -G localhost:8787/v1/receipts \
  --data-urlencode 'filter=merchant == "Costco" && total.amount > 100' \
  --data-urlencode 'order_by=-purchase_time'

# History, delete and restore
curl localhost:8787/v1/receipts/costco-oct-9/revisions
curl -X DELETE localhost:8787/v1/receipts/costco-oct-9
curl -X POST localhost:8787/v1/receipts/costco-oct-9:undelete
```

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

Collections: `people`, `photos`, `events`, `receipts`, `transactions`,
`places`, `documents`. Errors are RFC 9457 problem details.

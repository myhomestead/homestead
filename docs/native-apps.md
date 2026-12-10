# Phone and web apps

An app on someone's phone (or a desktop or web app) can work with a family's
Homestead. It connects with OAuth, declares its own data schemas right inside
the sign-in handshake—**no website required**—acts for the person who connected
it, and keeps a local copy of its records synced through `/v1/changes`.
`clients/` has the library that does the work (see `docs/native-library.md`).

For now a Homestead keeps one set of data, so every connected app works on
the family's shared records, within the permissions and collection bindings it
was allowed.

## What a family member does

1. **Find the Homestead.** In the app, they choose to connect, then scan the
   code under Settings → Connect a phone app (or their own page, for members),
   or type the Homestead's address (either its front door HTTPS address,
   Tailscale address, or a Home Wi-Fi `.local` address like
   `http://ellis.local:8787`).
2. **Sign in and approve.** The app opens the Homestead's approval page in the
   phone's browser (not a web view). They sign in with their passkey and see
   the app's name, what permissions it asks for in plain words, and what
   collections it defines.
3. **Share or keep separate on overlap.** If the app declares a collection that
   overlaps with one already in the Homestead (for example, `chores` when the
   family already has `tasks`), the admin sees a clear two-option choice:
   **Share with `<existing>`** (creating a field-mapped binding automatically)
   or **Keep separate**.
4. **The family allows each app once.** If an admin connects it, that allows
   the app and provisions its collections/bindings atomically. If a member
   connects first, the app connects but waits for an admin to allow it under
   Apps; once allowed, it starts working immediately without signing in again.
5. **It acts as them.** The app can do what it was allowed, and never more
   than the person could do themselves (a member's app can't change `people`,
   for example).
6. **Inspecting or stopping.** Admins can open any connected app under Apps to
   view its **Data & connections** (declared collections, active bindings, and
   Unlink controls) or remove it. Everyone sees their own connections and can
   disconnect at any time.

## Zero-website sign-in schema handshake

Indie mobile, desktop, and TestFlight apps do **not** need a domain or hosted
metadata website to connect to a Homestead. During dynamic registration
(`POST /oauth/register`), the app sends its `schema_version`, `collections`,
and `scopes` directly:

```json
{
  "client_name": "GroceryGo",
  "redirect_uris": ["app.grocerygo:/oauth"],
  "scopes": ["grocery_items:write"],
  "schema_version": 1,
  "collections": [
    {
      "name": "grocery_items",
      "type_name": "grocery_item",
      "id_prefix": "gr",
      "description": "Shared family grocery list",
      "fields": [
        { "name": "item", "kind": "string", "required": true },
        { "name": "aisle", "kind": "string" },
        { "name": "checked", "kind": "bool" }
      ]
    }
  ]
}
```

In `homestead-client`, pass `schemaVersion` and `collectionsJson` in
`AppConfig` (with `clientId: ""`) and the library handles registration,
schema syncing, and `X-Homestead-Schema-Version` headers automatically.

### Optional HTTPS metadata document

Publishers who already host a website may optionally publish a metadata
document at an HTTPS `client_id` URL:

```json
{
  "client_id": "https://chorely.app/homestead.json",
  "client_name": "Chorely",
  "client_uri": "https://chorely.app",
  "logo_uri": "https://chorely.app/icon.png",
  "redirect_uris": ["https://chorely.app/homestead/callback", "app.chorely:/oauth"],
  "homestead": {
    "permissions": ["chores:write", "people:read"],
    "extensions": ["chorely"],
    "schema_version": 1,
    "collections": [ ... ]
  }
}
```

- `redirect_uris`: HTTPS Universal/App Links, a reverse-domain scheme
  (`app.chorely:/oauth`), or loopback `http://127.0.0.1:<port>` for desktop apps.
- `homestead.permissions`: collection scopes (`<collection>:read|extend|write`),
  `blobs:read`, and `blobs:write`. Builder scopes and `*`
  are not allowed.

## Schema updates across app releases

When an updated version of a native app ships with a new `schema_version` or
modified `collections`, it calls:

```
POST /v1/apps/{app_id}:syncSchema
{"schema_version": 2, "collections": [ ... ]}
```

- **Additive changes** return `{"status": "applied", ...}` immediately and keep
  v1 bindings active so family members on older app versions keep working via
  `X-Homestead-Schema-Version: 1` while updated phones send
  `X-Homestead-Schema-Version: 2`.
- **Breaking changes** return `{"status": "pending_approval", "proposal": "proposals/..."}`
  and open a `schema_migration` Proposal for an admin or AI agent to review.

## The protocol

The same OAuth 2.1 endpoints as agents (`docs/agents.md`), with app
permissions as the scope:

```
GET  /.well-known/oauth-authorization-server
POST /oauth/register
GET  /oauth/authorize?response_type=code&client_id=…
       &redirect_uri=app.grocerygo:/oauth&scope=grocery_items:write&code_challenge=…
       &code_challenge_method=S256&state=…
POST /oauth/token   grant_type=authorization_code | refresh_token
POST /oauth/revoke
```

- PKCE S256 is required. Access tokens last an hour; refresh tokens rotate on
  every use, and a reused one ends the connection. Connections lapse after 30
  days unused.
- The redirect carries `code`, `state` and `iss` (verify `iss` matches the
  Homestead you started with).
- `GET /v1/sessions/current` returns `household_approval`:
  `{"state": "pending" | "approved" | "declined", "requested_scopes": […], "approved_scopes": […]}`.
- Send `X-Homestead-Schema-Version: <N>` on API and `/v1/changes` requests so
  the hub translates records cleanly through that schema version's bindings.

Admins: `GET /v1/app-approvals`, `POST /v1/app-approvals/{app}:approve`
(accepting `collection_resolutions`) or `:decline`, `GET/POST /v1/bindings`,
`DELETE /v1/bindings/{id}`, and `DELETE /v1/apps/{app}`. Anyone signed in:
`GET /v1/homestead:connectCode` returns QR codes for front door and Home Wi-Fi.

## Not done yet

- First-party native iOS and Android apps (today `clients/` provides the `homestead-client` Rust/Swift/Kotlin library and phones use responsive web apps).
- Push notifications (until then, apps receive live updates via
  `/v1/changes?wait=30`).
- Per-person private records.

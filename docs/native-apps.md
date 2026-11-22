# Phone and web apps

An app on someone's phone (or a web app, or a desktop app) can work with a
family's Homestead. It connects with OAuth, acts for the person who
connected it, and keeps its own copy of the records it uses through the
change feed. `clients/` has the library that does the work (see
`docs/native-library.md`).

For now a Homestead keeps one set of data, so every connected app works on
the family's shared records, within the permissions it was allowed.

## What a family member does

1. **Find the Homestead.** In the app, they choose to connect, then scan
   the code under Settings → Connect a phone app (or their own page, for
   members), or type the Homestead's address. Phones reach it through its
   front door (`docs/frontdoor.md`): on the hub computer's own address
   they can't reach it, or use passkeys.
2. **Sign in and approve.** The app opens the Homestead's approval page in
   the phone's browser (not a web view). They sign in with their passkey
   and see who the app is ("From chorely.app", or a warning for unverified
   apps), what it will be able to do, in plain words, and where sign-in
   finishes. Then they connect.
3. **The family allows each app once.** If an admin connects it, that also
   allows it for the family. If a member connects first, the app connects
   but can't reach any records yet; the admins get a message, and the app
   shows that it's waiting. When an admin allows it under Apps, it starts
   working at once, with no need to sign in again. After that, anyone in
   the family connects it without waiting.
4. **It acts as them.** The app can do what it was allowed, and never more
   than the person could do themselves (a member's app can't add people,
   for example).
5. **Stopping.** Everyone sees their connections on their page (admins see
   everyone's under Settings) and can disconnect one. An admin removing
   the app under Apps stops every connection to it, and the next one asks
   again.

## What an app publisher does

Publish a description at an HTTPS address, and use that address as the
OAuth `client_id`:

```json
{
  "client_id": "https://chorely.app/homestead.json",
  "client_name": "Chorely",
  "client_uri": "https://chorely.app",
  "logo_uri": "https://chorely.app/icon.png",
  "redirect_uris": ["https://chorely.app/homestead/callback", "app.chorely:/oauth"],
  "homestead": {
    "permissions": ["tasks:write", "people:read", "notifications:write"],
    "extensions": ["chorely"]
  }
}
```

- `client_id` must be the address the file is served from. The hub fetches
  it when someone connects (HTTPS, public addresses only, no redirects, at
  most 16 KB, refreshed after a day), so the name the family sees is the
  one the publisher serves.
- `redirect_uris`: HTTPS addresses that the phone hands to the app (iOS
  Universal Links, Android App Links), which are safest, or the app's own
  reverse-domain scheme (`app.chorely:/oauth`), or `http://127.0.0.1:<port>`
  for desktop apps. They must match exactly.
- `homestead.permissions` is the most the app may ask for: record
  collections (`tasks:read`, `tasks:extend`, `tasks:write`, …), `blobs:read`,
  `blobs:write` and `notifications:write`. Builder scopes and `*` aren't
  allowed. The OAuth `scope` asks for some or all of these, space-separated.
- `homestead.extensions` are the `ext.<name>` fields the app keeps on
  records, as for installed apps. An admin can't allow an app whose names
  another app already uses.
- The app's name inside the Homestead comes from the address:
  `https://chorely.app/homestead.json` is `apps/chorely-app`.

Apps in development can skip the document and register themselves
(`POST /oauth/register`, as agents do). They show as unverified.

## The protocol

The same endpoints as agents (`docs/agents.md`), with app permissions as the
scope:

```
GET  /.well-known/oauth-authorization-server
GET  /oauth/authorize?response_type=code&client_id=https://chorely.app/homestead.json
       &redirect_uri=app.chorely:/oauth&scope=tasks:write&code_challenge=…
       &code_challenge_method=S256&state=…
POST /oauth/token   grant_type=authorization_code | refresh_token
POST /oauth/revoke
```

- PKCE S256 is required. Access tokens last an hour; refresh tokens rotate
  on every use, and a reused one ends the connection. A connection lapses
  after 30 days unused.
- The redirect carries `code`, `state` and `iss` (check `iss` is the
  Homestead you started with).
- `GET /v1/sessions/current` with the app's token says whom it acts for and,
  under `household_approval`, whether the family has allowed it yet:
  `{"state": "pending" | "approved" | "declined", "requested_scopes": […],
  "approved_scopes": […]}`. While it's waiting, record calls answer 403.

Admins: `GET /v1/app-approvals`, `POST /v1/app-approvals/{app}:approve` or
`:decline`. Removing: `DELETE /v1/apps/{app}`. Anyone signed in:
`GET /v1/homestead:connectCode` returns the address phones use, as a QR code
(`svg`), and whether phones can reach it yet.

## Not done yet

- Finding the Homestead on home Wi-Fi without scanning (local network
  discovery). Phones need the front door's HTTPS address for passkeys, so
  this would only fill in the address.
- Push notifications: they need each publisher's Apple and Google keys.
  Until then, apps get changes while they're open (`/v1/changes?wait=30`).
- Records that belong to one person.

# Authentication and tokens

Homestead authenticates server operators, end-users, web apps, and AI agents with strict isolation between them:

- **Isolated operator accounts (`superusers`).** Superusers live in a separate table from `users`. They never appear in `GET /v1/users`, cannot be created through app self-signup, and are never delegated to AI agents.
- **Isolated admin and app cookies.** When you host a frontend at `/` with `--public-dir` or a Blueprint, the Admin Console at `/_/` uses `hs_admin` (`__Host-hs_admin` over HTTPS) and your app uses `hs_session` (`__Host-hs_session`). You can stay signed into `/_/` while testing `/` as a regular user or visitor.
- **Private credential storage.** Argon2id password hashes, reset tokens, and WebAuthn credentials stay in private auth tables. They never appear in records, `/v1/changes`, search, or MCP responses.

---

## Principals

| Principal | Path | Auth methods | Effective permissions |
| --- | --- | --- | --- |
| Superuser (operator) | `superusers/{id}` | Email and password, WebAuthn passkey | `is_superuser = true`. Full operator access in Admin Console and REST. Still forced to `is_agent = true` on `/mcp`. |
| End-user | `users/{id}` | Email and password, WebAuthn passkey, external OAuth2 or OIDC, invite | Governed by Permissions v2 (`groups`, `grants`, and collection CEL rules). |
| App or agent | `apps/{id}` | Scoped API token or OAuth 2.1 client | Bound by scopes, optional expiry, and optional CEL attenuation. Agents set `is_agent = true`. |
| Delegated agent | `apps/{id}` for `users/{id}` | OAuth 2.1 MCP token or RFC 8628 device token | Intersection of the user's permissions, token scopes, and CEL constraint. Always `is_agent = true` and `is_superuser = false`. |

---

## Manage superusers

<!-- tabs:start -->
#### Interactive first run
```sh
homestead serve --open
```
Homestead prints a one-time setup code and opens the setup screen so you can create your first superuser.

#### Headless, Docker, or CI
```sh
HOMESTEAD_SUPERUSER_EMAIL=admin@example.com \
HOMESTEAD_SUPERUSER_PASSWORD='change-me-now' \
homestead serve
```
Homestead creates or updates the superuser on startup without logging passwords.

#### CLI commands
```sh
homestead superuser create --email admin@example.com --password '...' --name "Alex"
homestead superuser upsert --email admin@example.com --password '...' --name "Alex"
homestead superuser list
homestead superuser delete admin@example.com

# Sign the CLI into a running server
homestead login --hub http://localhost:8787 --email admin@example.com --password '...'
```
Homestead refuses to delete the last remaining superuser.
<!-- tabs:end -->

---

## Configure end-user auth, passkeys, and OAuth2

The built-in `users` collection works like any other AEP collection (`GET`, `POST`, `PATCH`, `DELETE /v1/users`, `?filter=`, `?expand=`, and SSE). It includes `email`, `email_verified`, `display_name`, `avatar`, and `disabled`. Add custom profile fields through `homestead.yaml` or `PATCH /v1/types/users`.

### Signup modes

Set `signup_mode` in **Users & Auth** (`#/users`) or with `PATCH /v1/auth/settings`:
- `open` lets anyone register through `POST /v1/auth:signUp`.
- `invite_only` requires an invite token minted by a superuser, `groups/admins` member, or delegated group manager (`POST /v1/auth:createInvite` or `hs.auth.createInvite()`). Invites can carry optional `groups` (assigned atomically on sign-up) and a small JSON `metadata` object (up to 4 KB) forwarded to `auth_invite_created` hooks and attached as `invite.metadata` on the `users` `after_create` hook payload.
- `closed` restricts account creation to superusers.

### Auth lifecycle hooks (email delivery without built-in SMTP)

Homestead emits async lifecycle hook events on the built-in `auth` collection so Pull Workers or Direct HTTP webhooks can deliver invite, password-reset, and email-verification emails through any provider (Resend, Postmark, SendGrid, SES, or a local dev worker):

- `auth_invite_created` — fires atomically when `POST /v1/auth:createInvite` creates a `user_invite` token.
- `auth_password_reset_requested` — fires atomically when `POST /v1/auth:requestPasswordReset` matches an active user (the HTTP route still returns a uniform `200 { requested: true }`; when at least one enabled `auth_password_reset_requested` hook exists, Homestead suppresses the `stderr` token log fallback).
- `auth_email_verification_requested` — fires atomically when an `email_verify` token is created.

Each invocation payload carries `verification_token`, `token_id`, `token_kind`, `email`, `principal`, `groups`, `metadata`, `expire_time`, and `created_by`. Security guardrails:

- `auth_*` hooks must target `collection: "auth"` and support `pull` and `http` transports only (`transport: "ai"` is rejected).
- `GET /v1/invocations` and `GET /v1/invocations/{id}` always redact `verification_token` as `"[redacted]"`.
- Once an invocation reaches a terminal state (`succeeded`, `dead_letter`, `failed`, or `timed_out`), Homestead scrubs `verification_token` from SQLite `payload_json` so raw one-time tokens never persist in backups.

### Sign in from a frontend (`@myhomestead/sdk`)

<!-- tabs:start -->
#### Hosted frontend (same-origin cookie)
```ts
import { createClient } from "@myhomestead/sdk";

// Zero-config when served through --public-dir or a Blueprint
const hs = createClient();

await hs.auth.signUp({
  email: "maya@example.com",
  password: "correct-horse-battery",
  display_name: "Maya",
});

await hs.auth.signInWithPassword({
  email: "maya@example.com",
  password: "correct-horse-battery",
});

const me = await hs.auth.me();
await hs.auth.signOut();
```

#### External SPA or mobile app (OAuth 2.1 PKCE)
```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({
  url: "https://api.example.com",
  auth: {
    mode: "oauth",
    clientName: "Task Tracker",
    redirectUri: `${window.location.origin}/callback`,
  },
});

if (!hs.auth.isSignedIn?.()) {
  await hs.auth.signIn?.();
}

// On your /callback route
await hs.auth.handleCallback?.();
```
The SDK handles Dynamic Client Registration (`POST /oauth/register`), PKCE S256 through Web Crypto, and single-flight rotating refresh tokens on `401`.
<!-- tabs:end -->

### Bearer-only CORS for external apps

Frontends hosted by Homestead (`--public-dir` or Blueprint UIs) call `/v1/*` same-origin. External browser apps (such as a Vite app at `http://localhost:5173` or an OAuth SPA on another domain) use Homestead's built-in bearer-only CORS policy:

- **Allowed origins.** Loopback origins (`localhost`, `127.0.0.1`, `[::1]` on any port) and any origin listed in a registered OAuth client's `redirect_uris`. Local dev requires no extra flags.
- **No cross-origin cookies.** Homestead never sends `Access-Control-Allow-Credentials`, preventing cross-origin cookie CSRF. External SPAs authenticate with OAuth 2.1 PKCE Bearer tokens.
- **Headers.** Exposes `ETag` and allows `Authorization`, `Content-Type`, `If-Match`, and `X-Homestead-Schema-Version`.

### External OAuth2, OIDC, and WebAuthn passkeys

- **Google, GitHub, Apple, or generic OIDC.** Configure external providers in **Users & Auth** (`#/users`) or with `hs.auth.oauthProviders.upsert(...)`. Register `https://<your-origin>/v1/auth/oauth/{provider}/callback` as the callback URL with your provider. External identities link to `users/{id}` accounts and are never enabled for `superusers`.
- **WebAuthn passkeys.** Browsers allow passkeys on `http://localhost` and any HTTPS `--origin`. Enroll passkeys through `/v1/auth/passkeys:startRegistration` and `/v1/auth/passkeys:finishRegistration`. See [Going to production](production.md) for HTTPS setup.

---

## Mint API tokens, device tokens, and attenuated child tokens

### Scoped app and agent tokens

Create tokens for backend services or AI agents. Always pass `--kind agent` for AI clients so Homestead enforces `actor.is_agent == true` on every endpoint:

```sh
# Create an agent token with read and propose-only access on expenses
homestead token create expense-bot \
  --name "Expense Triage Bot" \
  --kind agent \
  --scopes "expenses:propose"
```

Collection scopes follow an inclusive hierarchy: `<collection>:read` is included in `<collection>:propose`, and both are included in `<collection>:write`. Special scopes include `blobs:read`, `blobs:write`, `ai:use`, `ai:vision`, `schema:read`, `schema:propose`, `schema:write`, and `grants:manage`. Only non-agent apps can receive `proposals:read` or `proposals:decide`.

### RFC 8628 device flow for CLIs and scripts

Mint scoped, expiring tokens from a terminal without handling passwords:

```sh
homestead login --hub http://localhost:8787 \
  --device \
  --scopes "tasks:propose" \
  --name "CI Triage Bot" \
  --ttl 3600
```

Homestead prints a short verification code (such as `ABCD-1234`) that a human approves in the Admin Console.

### Token attenuation for subagents

Any authenticated caller, including an orchestrator agent, can mint a narrower, short-lived child token with `homestead token attenuate`, `hs.tokens.attenuate(...)`, `POST /v1/tokens:attenuate`, or the MCP `attenuate_token` tool:

```ts
const child = await hs.tokens.attenuate({
  scopes: ["expenses:propose"], // must be narrower than or equal to parent scopes
  ttl_seconds: 900, // capped at parent expiry (max 24h if parent has none)
  cel_constraint: 'record.owner == "groups/finance"', // combined with parent via AND
});
```

Child tokens can never widen scopes, extend expiry beyond the parent, or relax parent CEL constraints.

---

## Security guarantees and instant revocation

- **No silent superuser delegation.** OAuth 2.1 MCP tokens and agent keys always run with `is_superuser = false` and `is_agent = true`.
- **Hard `is_agent` blocklist on auth administration.** Every `/v1/superusers*`, `/v1/auth/settings`, `:changePassword`, `:setPassword`, `:createPasswordResetToken`, `:createInvite`, `:impersonate`, and passkey route rejects `actor.is_agent == true` with `403 Forbidden`.
- **Instant live revocation.** Setting `disabled: true` on a user or calling `POST /v1/users/{id}:revokeSessions` invalidates active tokens and disconnects open `/v1/changes:stream` and `/mcp` SSE connections immediately.
- **Timing-safe login and audit log.** Unknown-email sign-in attempts run a dummy Argon2id check to prevent account enumeration. Homestead logs every sign-in, failure, reset, impersonation, and revocation in `GET /v1/auth-events`.
- **Audited operator impersonation.** Superusers can mint a short-lived impersonation token (default 15 minutes, max 1 hour) through `POST /v1/users/{id}:impersonate` to test permissions.

---

## Auth HTTP endpoints

| Area | Routes |
| --- | --- |
| Superusers and config | `POST /v1/superusers:bootstrap`, `POST /v1/superusers:signInWithPassword`, `GET`, `POST`, `DELETE /v1/superusers`, `GET /v1/auth/config`, `GET`, `PATCH /v1/auth/settings` |
| End-user auth | `POST /v1/auth:signUp`, `POST /v1/auth:signInWithPassword`, `POST /v1/auth:signOut`, `GET /v1/auth/me`, `POST /v1/auth:changePassword`, `POST /v1/auth:requestPasswordReset`, `POST /v1/auth:confirmPasswordReset`, `POST /v1/auth:createInvite` |
| OAuth2 and passkeys | `GET`, `POST /v1/auth/oauth/providers`, `GET /v1/auth/oauth/{provider}/callback`, `GET`, `DELETE /v1/auth/identities`, `GET /v1/auth/passkeys`, `POST /v1/auth/passkeys:startRegistration`, `POST /v1/auth/passkeys:finishRegistration` |
| Operator user admin | `GET`, `POST`, `PATCH`, `DELETE /v1/users`, `POST /v1/users/{id}:setPassword`, `:createPasswordResetToken`, `:revokeSessions`, `:impersonate` |
| Tokens and OAuth 2.1 | `POST /oauth/register`, `/oauth/authorize`, `/oauth/token`, `POST /v1/tokens:attenuate`, `GET /v1/auth-events` |

---

## Next steps

<!-- cards:start -->
- [Permissions and multi-tenancy](permissions.md): Organize users into groups, add grants, and write CEL policies.
- [AI agents and MCP](agents.md): Connect Claude Code, Cursor, and custom agents over OAuth 2.1 MCP.
- [Going to production](production.md): Set `--origin` for HTTPS cookies, passkeys, and OAuth discovery.
<!-- cards:end -->

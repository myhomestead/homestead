# Authentication & Tokens

Homestead includes a built-in authentication system designed for both web/mobile apps and AI agents, with strict separation between server operators, end-users, and autonomous clients.

- **Operators (`superusers`) never mix with app users (`users`):** Superusers live in an isolated table—never exposed in `GET /v1/users`, never mixed into app self-signup, and never silently delegated to AI agents.
- **Isolated Admin vs. App cookies:** When hosting a frontend at `/` (`--public-dir` or a Blueprint), the Admin Console at `/_/` uses `hs_admin` / `__Host-hs_admin` while your hosted app uses `hs_session` / `__Host-hs_session`. Stay signed into `/_/` as operator while testing `/` as a signed-out visitor or regular user.
- **Secrets stay private:** Argon2id password hashes, reset tokens, and WebAuthn credentials live in private auth tables and never appear in records, `/v1/changes`, search, or MCP responses.

---

## 1. Principals at a Glance

| Principal | Path | How They Authenticate | Effective Permissions |
| --- | --- | --- | --- |
| **Superuser (Operator)** | `superusers/{id}` | Email + Password, WebAuthn Passkey | `is_superuser = true`; full operator access in Console & REST (still forced to `is_agent = true` if used on `/mcp`). |
| **End-User** | `users/{id}` | Email + Password, Passkey, External OAuth2/OIDC, Invite | Governed strictly by Permissions v2 (`groups`, `grants`, collection CEL rules). |
| **App / Agent** | `apps/{id}` | Scoped API token or OAuth 2.1 client | Bound by explicit scopes, optional expiry, and CEL attenuation. Agents carry `is_agent = true`. |
| **Delegated Agent** | `apps/{id}` for `users/{id}` | OAuth 2.1 MCP token or RFC 8628 device token | Intersection of the user's permissions, token scopes, and CEL constraint. Always `is_agent = true`, `is_superuser = false`. |

---

## 2. Managing Superusers (Operators)

<!-- tabs:start -->
#### Interactive First Run
```sh
homestead serve --open
```
Homestead prints a one-time setup code and opens the setup screen where you create your initial superuser.

#### Headless / Docker / CI
```sh
HOMESTEAD_SUPERUSER_EMAIL=admin@example.com \
HOMESTEAD_SUPERUSER_PASSWORD='change-me-now' \
homestead serve
```
Idempotently creates or updates the superuser on startup without logging passwords.

#### CLI Commands
```sh
homestead superuser create --email admin@example.com --password '...' --name "Alex"
homestead superuser upsert --email admin@example.com --password '...' --name "Alex"
homestead superuser list
homestead superuser delete admin@example.com

# Sign the CLI into a running server
homestead login --hub http://localhost:8787 --email admin@example.com --password '...'
```
*(Homestead refuses to delete the last remaining superuser.)*
<!-- tabs:end -->

---

## 3. End-User Sign-Up, Passwords, Passkeys & OAuth2/OIDC

The built-in `users` collection works like any AEP collection (`GET/POST/PATCH/DELETE /v1/users`, `?filter=`, `?expand=`, SSE) with core fields `email`, `email_verified`, `display_name`, `avatar`, and `disabled`. Add custom profile fields via `homestead.yaml` or `PATCH /v1/types/users`.

### Signup Modes

Configure `signup_mode` in **Users & Auth** (`#/users`) or via `PATCH /v1/auth/settings`:
- `open` — anyone can self-register via `POST /v1/auth:signUp`.
- `invite_only` — requires an invite token minted by a superuser (`POST /v1/auth:createInvite` or `hs.auth.createInvite()`).
- `closed` — only superusers can create accounts.

### Signing In from Your Frontend (`@myhomestead/sdk`)

<!-- tabs:start -->
#### Hosted Frontend (Same-Origin Cookie)
```ts
import { createClient } from "@myhomestead/sdk";

// Zero-config when served via --public-dir or a Blueprint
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

#### External SPA / Mobile App (OAuth 2.1 + PKCE S256)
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

// On your /callback route:
await hs.auth.handleCallback?.();
```
The SDK automatically handles Dynamic Client Registration (`POST /oauth/register`), PKCE S256 via Web Crypto, and single-flight rotating refresh tokens on `401`.
<!-- tabs:end -->

### Bearer-Only CORS for External Apps

Frontends hosted directly by Homestead (`--public-dir` or Blueprint UIs) call `/v1/*` same-origin. External browser apps (such as Vite at `http://localhost:5173` or an OAuth-connected SPA on another domain) use strict **bearer-only CORS** built into Homestead:

- **Allowed origins:** Loopback origins (`localhost`, `127.0.0.1`, `[::1]` on any port) plus any origin registered in an OAuth client's `redirect_uris`—no extra CLI flags needed for local Vite/Next.js dev.
- **No cross-origin cookies:** Homestead never sends `Access-Control-Allow-Credentials`, preventing cross-origin cookie CSRF. External SPAs authenticate with OAuth 2.1 PKCE Bearer tokens.
- **Headers:** Exposes `ETag` and allows `Authorization`, `Content-Type`, `If-Match`, and `X-Homestead-Schema-Version`.

### External OAuth2 / OIDC Providers & Passkeys

- **Google, GitHub, Apple, or Generic OIDC:** Configure external sign-in providers under **Users & Auth** (`#/users`) or `hs.auth.oauthProviders.upsert(...)`. Register `https://<your-origin>/v1/auth/oauth/{provider}/callback` as the redirect URI with your identity provider. External identities link cleanly to `users/{id}` accounts (and are intentionally disabled for `superusers`).
- **WebAuthn Passkeys:** Enabled on `http://localhost` and any HTTPS `--origin` via `/v1/auth/passkeys:startRegistration` and `/v1/auth/passkeys:finishRegistration`. See [Going to Production](production.md) for HTTPS setup.

---

## 4. API Tokens, Device Flow & Token Attenuation

### Scoped App & Agent Tokens

Create explicit tokens for backend services or AI agents—always marking AI clients with `--kind agent` so `actor.is_agent == true` is enforced across every endpoint:

```sh
# Create an AI agent token with read + propose-only access on expenses
homestead token create expense-bot \
  --name "Expense Triage Bot" \
  --kind agent \
  --scopes "expenses:propose"
```

Scope levels per collection follow a strict inclusive hierarchy: `<collection>:read` < `<collection>:propose` < `<collection>:write` (so `expenses:write` implies both `expenses:propose` and `expenses:read`, and `expenses:propose` implies `expenses:read`). Special scopes include `blobs:read`, `blobs:write`, `ai:use`, `ai:vision`, `schema:read|propose|write`, `grants:manage`, and (for non-agent apps only) `proposals:read` / `proposals:decide`.

### RFC 8628 Device Flow (Headless CLIs & Scripts)

Mint scoped, time-bounded tokens from a terminal without handling passwords:

```sh
homestead login --hub http://localhost:8787 \
  --device \
  --scopes "tasks:propose" \
  --name "CI Triage Bot" \
  --ttl 3600
```

Homestead prints a short verification code (e.g. `ABCD-1234`) that a human approves in the Console.

### Token Attenuation (Least-Privilege Subagent Delegation)

Any authenticated caller—including an orchestrator agent—can mint a strictly narrower, short-lived child token via `homestead token attenuate`, `hs.tokens.attenuate(...)`, `POST /v1/tokens:attenuate`, or the MCP `attenuate_token` tool:

```ts
const child = await hs.tokens.attenuate({
  scopes: ["expenses:propose"], // must be <= parent scopes
  ttl_seconds: 900, // capped at parent expiry (max 24h if parent has none)
  cel_constraint: 'record.owner == "groups/finance"', // AND-ed with parent
});
```

Child tokens can **never** widen scopes, extend TTL beyond the parent, or relax parent CEL constraints.

---

## 5. Security Guarantees & Instant Revocation

- **Zero silent superuser delegation:** OAuth 2.1 MCP tokens and agent keys always run with `is_superuser = false` and `is_agent = true`.
- **Hard `is_agent` blocklist on auth administration:** Every `/v1/superusers*`, `/v1/auth/settings`, `:changePassword`, `:setPassword`, `:createPasswordResetToken`, `:createInvite`, `:impersonate`, and passkey route unconditionally rejects `actor.is_agent == true` with `403 Forbidden`.
- **Instant live revocation:** Setting `disabled: true` on a user or calling `POST /v1/users/{id}:revokeSessions` immediately invalidates active sessions **and** terminates open `/v1/changes:stream` and `/mcp` SSE connections.
- **Timing-safe login & audit trail:** Unknown-email logins run a dummy Argon2id check to prevent enumeration, and every sign-in, failure, reset, impersonation, and revocation is recorded in `GET /v1/auth-events`.
- **Operator impersonation (`:impersonate`):** Superusers can mint a short-lived (default 15m, max 1h), audited impersonation token via `POST /v1/users/{id}:impersonate` to debug user permissions safely.

---

## 6. Auth HTTP Endpoints Quick Reference

| Area | Key Routes |
| --- | --- |
| **Superusers & Config** | `POST /v1/superusers:bootstrap`, `POST /v1/superusers:signInWithPassword`, `GET/POST/DELETE /v1/superusers`, `GET /v1/auth/config`, `GET/PATCH /v1/auth/settings` |
| **End-User Auth** | `POST /v1/auth:signUp`, `POST /v1/auth:signInWithPassword`, `POST /v1/auth:signOut`, `GET /v1/auth/me`, `POST /v1/auth:changePassword`, `POST /v1/auth:requestPasswordReset`, `POST /v1/auth:confirmPasswordReset`, `POST /v1/auth:createInvite` |
| **OAuth2 & Passkeys** | `GET/POST /v1/auth/oauth/providers`, `GET /v1/auth/oauth/{provider}/callback`, `GET/DELETE /v1/auth/identities`, `GET /v1/auth/passkeys`, `POST /v1/auth/passkeys:startRegistration`, `POST /v1/auth/passkeys:finishRegistration` |
| **Operator User Admin** | `GET/POST/PATCH/DELETE /v1/users`, `POST /v1/users/{id}:setPassword`, `:createPasswordResetToken`, `:revokeSessions`, `:impersonate` |
| **Tokens & OAuth 2.1** | `POST /oauth/register`, `/oauth/authorize`, `/oauth/token`, `POST /v1/tokens:attenuate`, `GET /v1/auth-events` |

---

## Next Steps

<!-- cards:start -->
- [Permissions & Multi-Tenancy](permissions.md) — Organize users into groups, add grants, and write CEL policies.
- [AI Agents & MCP](agents.md) — Connect Claude Code, Cursor, and custom agents over OAuth 2.1 MCP.
- [Going to Production](production.md) — Configure `--origin` for HTTPS cookies, passkeys, and OAuth discovery.
<!-- cards:end -->

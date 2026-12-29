# Authentication

Homestead includes a complete authentication system built for both web/mobile apps and AI agents:

- **Strict separation of operators (`superusers`) and app users (`users`):** Server operators live in an isolated table—never exposed in `GET /v1/users`, never mixed into app self-signup, and never silently delegated to AI agents.
- **Isolated Admin vs. App cookies:** When hosting a frontend at `/` with `--public-dir` or a Blueprint, the Admin Console at `/_/` uses `hs_admin` / `__Host-hs_admin` cookies while your hosted app uses `hs_session` / `__Host-hs_session`. You can stay logged into the Console while testing your app as a regular or anonymous user.
- **Multiple auth methods out of the box:** Argon2id email + password, WebAuthn passkeys, external OAuth2 / OIDC providers (Google, GitHub, Apple, generic OIDC), RFC 8628 device authorization for CLIs/agents, and OAuth 2.1 + PKCE S256 for apps and MCP clients.
- **Secrets stay private:** Password hashes, verification tokens, and passkey credentials live in private auth tables and never appear in records, `/v1/changes`, search, or MCP responses.

---

## 1. Principals at a Glance

| Principal | Path | Auth Methods | Permissions |
| --- | --- | --- | --- |
| **Superuser (Operator)** | `superusers/{id}` | Email + Password, WebAuthn Passkey | `is_superuser = true`; full operator access in Console and direct REST (still subject to `is_agent = true` if used over `/mcp`). |
| **User (End-User)** | `users/{id}` | Email + Password, WebAuthn Passkey, External OAuth2/OIDC, Invites | Governed strictly by Permissions v2 (`groups`, `grants`, collection CEL rules). |
| **App / Agent** | `apps/{id}` | Scoped API token or OAuth 2.1 client | Bound by explicit scopes, optional expiry, and optional CEL attenuation. Agents run with `is_agent = true`. |
| **Delegated Agent** | `apps/{id}` on behalf of `users/{id}` | OAuth 2.1 MCP token or RFC 8628 device token | Effective access = intersection of the user's permissions, token scopes, and CEL constraints. Always `is_agent = true`, `is_superuser = false`. |

---

## 2. Bootstrapping & Managing Superusers

### Interactive First Run

Start `homestead serve --open`—Homestead prints a one-time setup code and opens the setup screen where you create your first superuser.

### Headless / Docker / CI Bootstrap

Set environment variables before starting `homestead serve` to idempotently create or update a superuser (passwords are never logged):

```sh
HOMESTEAD_SUPERUSER_EMAIL=admin@example.com \
HOMESTEAD_SUPERUSER_PASSWORD='change-me-now' \
homestead serve
```

### CLI Superuser Commands

```sh
homestead superuser create --email admin@example.com --password '...' --name "Alex"
homestead superuser upsert --email admin@example.com --password '...' --name "Alex"
homestead superuser list
homestead superuser delete admin@example.com

# Sign in the CLI against a running server
homestead login --hub http://localhost:8787 --email admin@example.com --password '...'
```

*(Homestead refuses to delete the last remaining superuser.)*

---

## 3. End-User Sign-Up, Sign-In & Passkeys

The built-in `users` collection works like any other AEP collection (`GET/POST/PATCH/DELETE /v1/users`, CEL `?filter=`, `?expand=`, SSE) and includes core fields `email`, `email_verified`, `display_name`, `avatar`, and `disabled`. You can add custom profile fields via `PATCH /v1/types/users` or `homestead.yaml`.

### Signup Modes

Configure `signup_mode` under **Users & Auth** (`#/users`) in the Console or via `PATCH /v1/auth/settings`:
- `open` — anyone can register via `POST /v1/auth:signUp`.
- `invite_only` — requires an invite token minted by a superuser (`POST /v1/users/{id}:createInvite`).
- `closed` — only superusers can create accounts.

### Signing In with `@myhomestead/sdk`

```ts
import { createClient } from "@myhomestead/sdk";

// In a Homestead-hosted browser app, createClient() auto-discovers the server URL
const hs = createClient();

// Register or sign in an end-user
await hs.auth.signUp({ email: "maya@example.com", password: "correct-horse-battery", display_name: "Maya" });
await hs.auth.signInWithPassword({ email: "maya@example.com", password: "correct-horse-battery" });

const me = await hs.auth.me();
await hs.auth.signOut();
```

For external browser apps (like a separate Vite/Next.js frontend on another origin), configure OAuth 2.1 + PKCE S256 in `createClient({ url, auth: { mode: "oauth", clientName: "My App", redirectUri } })`—see [API & JavaScript SDK](aep-client-sdk.md).

---

## 4. External OAuth2 / OIDC & Device Flow

### External OAuth2 / OIDC Providers (Google, GitHub, Apple, Generic OIDC)

Configure external sign-in providers for end-users (`users`) under **Users & Auth** (`#/users`) or `PATCH /v1/auth/settings` (`oauth_providers`). External identities link cleanly to `users/{id}` accounts (external OAuth is intentionally never enabled for `superusers`).

### RFC 8628 Device Authorization (Headless CLIs & Agents)

Mint scoped, time-bounded tokens from a terminal without handling passwords:

```sh
homestead login --hub http://localhost:8787 \
  --device \
  --scopes "tasks:read,tasks:propose" \
  --name "CI Triage Bot" \
  --ttl 3600
```

Homestead prints a short verification code (e.g. `ABCD-1234`) that a human approves in the Console—granting only the requested scopes and expiration.

---

## 5. Agentic Security Guardrails & Instant Revocation

- **Zero silent superuser delegation:** OAuth 2.1 MCP tokens and agent API keys always run with `is_superuser = false` and `is_agent = true`.
- **Hard `is_agent` blocklist on auth administration:** Every `/v1/superusers*`, `/v1/auth/settings`, `:changePassword`, `:setPassword`, `:createPasswordResetToken`, `:impersonate`, and passkey enrollment route rejects `actor.is_agent == true` with `403 Forbidden`.
- **Instant live revocation:** Setting `disabled: true` on a user or calling `POST /v1/users/{id}:revokeSessions` immediately terminates all active sessions, `/v1/changes:stream` listeners, and `GET /mcp` SSE streams.
- **Timing-safe login & audit log:** Unknown-email logins perform a dummy Argon2id check to prevent account enumeration, and every login, failure, reset, impersonation, and revocation is recorded in `GET /v1/auth-events`.

---

## 6. HTTP API Reference

### Superuser & Auth Config

| Method & Path | Auth | Behavior |
| --- | --- | --- |
| `POST /v1/superusers:bootstrap` | One-time setup code (only when 0 superusers exist) | Creates initial superuser and clears setup code. |
| `POST /v1/superusers:signInWithPassword` | Public (rate-limited) | Verifies `{ email, password }`, sets `hs_admin` HttpOnly cookie, returns `{ token, superuser, expire_time }`. |
| `GET /v1/superusers`, `POST /v1/superusers`, `DELETE /v1/superusers/{id}` | Superuser | List, create, or delete operators. |
| `GET /v1/auth/settings`, `PATCH /v1/auth/settings` | Superuser (`!is_agent`) | Read/update `signup_mode`, `password_min_length`, `require_email_verification`, `allow_passkeys`, `oauth_providers`. |
| `GET /v1/auth/config` | Public | Safe public login metadata for UIs (`has_superuser`, `signup_mode`, `password_min_length`, `allow_passkeys`, `oauth_providers`). |

### End-User Auth (`/v1/auth:*`)

| Method & Path | Auth | Behavior |
| --- | --- | --- |
| `POST /v1/auth:signUp` | Public (rate-limited) | `{ email, password, display_name?, invite_token? }` — enforces `signup_mode` and password policy. |
| `POST /v1/auth:signInWithPassword` | Public (rate-limited) | Verifies `{ email, password }`, sets `hs_session` HttpOnly cookie, returns `{ token, user, expire_time }`. |
| `POST /v1/auth:signOut` | Authenticated | Revokes the active session and clears its cookie. |
| `GET /v1/auth/me` | Authenticated | Returns `{ kind, principal, is_superuser, is_agent, user?, superuser?, groups, scopes?, expire_time? }`. |
| `POST /v1/auth:changePassword` | Human (`!is_agent`) | `{ current_password, new_password, revoke_other_sessions? }`. |
| `POST /v1/auth:requestPasswordReset` / `:confirmPasswordReset` | Public (rate-limited) | Timing-safe 30-minute one-time reset token flow (revokes all existing sessions on confirm). |

### Operator User Administration (`/v1/users/*`)

| Method & Path | Auth | Behavior |
| --- | --- | --- |
| `GET/POST /v1/users`, `GET/PATCH/DELETE /v1/users/{id}` | Superuser / Permissions v2 | Standard AEP user CRUD (`disabled: true` revokes sessions immediately). |
| `POST /v1/users/{id}:setPassword` | Superuser (`!is_agent`) | Directly set or rotate a user's password. |
| `POST /v1/users/{id}:createPasswordResetToken` | Superuser (`!is_agent`) | Mint a 30-minute one-time reset token for out-of-band delivery. |
| `POST /v1/users/{id}:createInvite` | Superuser (`!is_agent`) | Mint an `invite_only` registration token (optionally bound to an email). |
| `POST /v1/users/{id}:revokeSessions` | Self or Superuser | Revoke all active tokens and disconnect live SSE/MCP streams. |
| `POST /v1/users/{id}:impersonate` | Superuser (`!is_agent`) | Mint a short-lived (default 15m, max 1h), audited impersonation token to debug permissions. |

# Homebase Auth v2 — Agentic BaaS Identity & Authentication

> **Status:** Approved Design Specification
> **Scope:** Homebase core authentication (`superusers`, `users`, credentials, sessions, delegated agent tokens, CLI/env bootstrap) and Homestead household preset layering.

---

## 1. Goals & Design Principles

Homebase is an AI-native, single-binary AEP backend. Auth v2 replaces bespoke setup-code-only / passkey-only bootstrapping with a standard BaaS authentication architecture purpose-built for **both** human applications and autonomous/delegated AI agents:

1. **Strict isolation between infrastructure operators (`superusers`) and application end-users (`users`):**
   - Server operators never appear in `GET /v1/users`, never share self-signup flows, and cannot accidentally be enumerated or mutated through app-level `users` rules.
2. **One unified credential & session engine:**
   - Both `superusers` and `users` share the same Argon2id password verifier, revocable opaque session store, WebAuthn passkeys, rate limiter, and `auth_events` audit trail.
3. **Secrets strictly out of record tables:**
   - Password hashes (`auth_passwords`), verification/reset tokens (`auth_verification_tokens`), and WebAuthn credentials (`passkeys`) live in private SQLite auth tables and are **never** serialized in record JSON, `GET /v1/changes`, SSE streams, FTS search, or MCP resources.
4. **Agentic-era security by default:**
   - First-class **delegated identity** (`subject` + `client` + `is_agent` + optional `scopes` + optional CEL `constraint` + `expire_time`).
   - Hard **anti-escalation guardrails**: any request with `actor.is_agent == true` is unconditionally blocked from managing `superusers`, changing `/v1/auth/settings`, resetting/changing passwords, enrolling passkeys, approving proposals, or impersonating users.
   - Instant live revocation: revoking a user's or agent's sessions immediately closes active `/v1/changes:stream` and `GET /mcp` SSE streams.
5. **Clean Homebase vs. Homestead layering:**
   - **Homebase (standalone):** Built-in `users` + `superusers`, default `signup_mode: "open"`, CLI + env-var + first-run superuser bootstrap. No `people` collection.
   - **Homestead (household platform):** Defaults `signup_mode: "invite_only"`, keeps `people` as a Homestead household profile collection alongside passkey/invite onboarding and local desktop sign-in.

---

## 2. Principal Model

Auth v2 defines four distinct principal shapes in `Principal` and `ActorContext`:

| Principal | Path | Auth Methods | Policy Evaluation |
| --- | --- | --- | --- |
| **Superuser** | `superusers/{id}` | Email + Password (Argon2id), WebAuthn Passkey | `actor.is_superuser = true`; bypasses record/collection policies for operator administration (`types`, `backups`, `auth/settings`, `users`, `groups`, `grants`). |
| **User** | `users/{id}` | Email + Password (Argon2id), WebAuthn Passkey, Invites (External OAuth2 in Phase 2) | Governed strictly by Permissions v2 (`groups`, `grants`, collection policy). |
| **Client / Agent** | `apps/{id}` (or `agents/{id}`) | Scoped API key / OAuth 2.1 token (passwordless) | `actor.is_agent = true` for agents; can belong to Permissions v2 `groups`; bound by explicit scopes and optional CEL token attenuation. |
| **Delegated Agent** | `apps/{id}` acting `on_behalf_of` `users/{id}` | OAuth 2.1 MCP token or attenuated token | Effective permissions = intersection of `users/{id}` permissions, client scopes, and token CEL constraint. Always `actor.is_agent = true` and `actor.is_superuser = false`. |

---

## 3. Data Model (SQLite)

### 3.1 Isolated `superusers` table
Never stored in `records`, `changes`, or FTS search indexes.

```sql
CREATE TABLE IF NOT EXISTS superusers (
    id           TEXT PRIMARY KEY,
    email        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    display_name TEXT NOT NULL DEFAULT '',
    create_time  TEXT NOT NULL,
    update_time  TEXT NOT NULL
);
```

- Canonical resource path: `superusers/{id}` (prefix `su`, e.g., `su8f3k2m9q`).
- The last remaining superuser cannot be deleted (`FailedPrecondition`).

### 3.2 Built-in `users` AEP collection
Registered as a built-in collection in Homebase with full AEP CRUD (`GET/POST/PATCH/DELETE /v1/users`), CEL `?filter=`, `expand`, `links`, SSE change streams, and Permissions v2 policies:

| Field | Kind | Notes |
| --- | --- | --- |
| `email` | `string` (optional) | Unique case-insensitive via `user_emails` / normalized index when present |
| `email_verified` | `bool` (default `false`) | Superuser-only writable |
| `display_name` | `string` (required) | Human-readable display name |
| `avatar` | `string` (optional) | Avatar URL or `blobs/{id}` reference |
| `disabled` | `bool` (default `false`) | Superuser-only writable; setting `true` revokes all active sessions |

Developers can extend `users` with additional custom profile fields via `PATCH /v1/types/users` (core auth fields cannot be removed).

**Default `users` Collection Policy:**
- `read`: `actor.id == record.path` (plus `superusers` always bypass)
- `update`: `actor.id == record.path` (fields `email_verified` and `disabled` writable only by `superusers`)
- `create` / `delete`: `superusers` only via REST `/v1/users`; self-service registration goes exclusively through `POST /v1/auth:signUp`.

### 3.3 Private Credential & Settings Tables

```sql
CREATE TABLE IF NOT EXISTS auth_passwords (
    principal     TEXT PRIMARY KEY,       -- "superusers/{id}" or "users/{id}"
    password_hash TEXT NOT NULL,          -- Argon2id PHC string
    update_time   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS auth_verification_tokens (
    id            TEXT PRIMARY KEY,
    token_hash    TEXT NOT NULL UNIQUE,   -- SHA-256 hex
    kind          TEXT NOT NULL,          -- "password_reset" | "email_verify" | "user_invite"
    principal     TEXT,                   -- target "users/{id}" (NULL for open email invite)
    email         TEXT,
    created_by    TEXT NOT NULL,
    create_time   TEXT NOT NULL,
    expire_time   TEXT NOT NULL,
    consumed_time TEXT
);

CREATE TABLE IF NOT EXISTS auth_settings (
    id                         INTEGER PRIMARY KEY CHECK (id = 1),
    signup_mode                TEXT NOT NULL DEFAULT 'open', -- 'open' | 'invite_only' | 'closed'
    password_min_length        INTEGER NOT NULL DEFAULT 8,
    require_email_verification INTEGER NOT NULL DEFAULT 0,
    allow_passkeys             INTEGER NOT NULL DEFAULT 1,
    oauth_providers_json       TEXT NOT NULL DEFAULT '[]',   -- reserved for Phase 2 External OAuth2
    update_time                TEXT NOT NULL
);
```

- **Password hashing:** Argon2id (`argon2` crate, randomized 16-byte salt per credential, PHC format).
- **Timing-safe sign-in:** Unknown email lookups perform a dummy Argon2id verification so sign-in timing cannot enumerate valid accounts.
- **Session tokens (`tokens` table):** Opaque high-entropy random tokens stored as SHA-256 hashes, supporting `kind IN ('superuser_session', 'user_session', 'impersonation', 'session', 'device', 'app', 'attenuated')`, sliding expiry, instant revocation, and live SSE/MCP termination.

---

## 4. AEP HTTP API Surface

### 4.1 Superuser Bootstrap & Management

| Method & Path | Auth | Behavior |
| --- | --- | --- |
| `POST /v1/superusers:bootstrap` | Setup/bootstrap code (only when 0 superusers exist) | Creates the initial `superusers/{id}` with Argon2id password, clears bootstrap code, returns `{ token, superuser, expire_time }`. |
| `POST /v1/superusers:signInWithPassword` | Public (rate-limited) | Verifies `{ email, password }`, returns `{ token, superuser, expire_time }` + sets HttpOnly session cookie. |
| `GET /v1/superusers` | Superuser | Lists operator accounts (`{ results: [...] }`). |
| `POST /v1/superusers` | Superuser | Creates an operator `{ email, password, display_name? }`. |
| `DELETE /v1/superusers/{id}` | Superuser | Deletes an operator and revokes their sessions (refuses to delete the last superuser). |
| `GET /v1/auth/settings` | Superuser | Reads `signup_mode`, `password_min_length`, `require_email_verification`, `allow_passkeys`, `oauth_providers`. |
| `PATCH /v1/auth/settings` | Superuser | Updates auth settings (hard-blocked for `is_agent == true`). |
| `GET /v1/auth/config` | Public | Safe public metadata for login/signup UIs: `{ has_superuser, signup_mode, password_min_length, allow_passkeys, oauth_providers }`. |

### 4.2 End-User Authentication (`/v1/auth:*`)

| Method & Path | Auth | Behavior |
| --- | --- | --- |
| `POST /v1/auth:signUp` | Public (rate-limited) | `{ email, password, display_name?, invite_token? }`. Enforces `signup_mode` (`open`, `invite_only`, `closed`), email uniqueness, and `password_min_length`. Creates `users/{id}` + password credential + returns `{ token, user, expire_time }`. |
| `POST /v1/auth:signInWithPassword` | Public (rate-limited) | `{ email, password }`. Rejects disabled users; returns `{ token, user, expire_time }` + HttpOnly cookie. |
| `POST /v1/auth:signOut` | Authenticated (`user` or `superuser`) | Revokes the active session token and clears the cookie. |
| `GET /v1/auth/me` | Authenticated (any principal) | Returns `{ kind, principal, is_superuser, is_agent, user?, superuser?, groups, scopes?, expire_time? }`. |
| `POST /v1/auth:changePassword` | Authenticated human (`!is_agent`) | `{ current_password, new_password, revoke_other_sessions? }`. Works for both `users` and `superusers`. |
| `POST /v1/auth:requestPasswordReset` | Public (rate-limited) | `{ email }`. Always returns `200` (no account enumeration). Creates a 30-minute hashed reset token (logged to stderr in local dev until SMTP/email transport is configured). |
| `POST /v1/auth:confirmPasswordReset` | Public (rate-limited) | `{ token, new_password }`. Consumes one-time token, updates Argon2id hash, revokes all existing sessions for that user. |

Existing WebAuthn Passkey endpoints remain supported alongside email + password.

### 4.3 Operator User Administration (`/v1/users/*`)

| Method & Path | Auth | Behavior |
| --- | --- | --- |
| `GET /v1/users` | Superuser / permitted via Permissions v2 | Standard AEP list (`filter`, `order_by`, `max_page_size`, `page_token`). |
| `POST /v1/users` | Superuser | Creates `users/{id}` with optional `password` (immediately sign-in-ready). |
| `GET /v1/users/{id}` | Self or Superuser | Standard AEP get (respects Permissions v2). |
| `PATCH /v1/users/{id}` | Self (profile fields) or Superuser | Updates user; setting `disabled: true` revokes all active sessions immediately. |
| `DELETE /v1/users/{id}` | Superuser | Soft-deletes user and revokes all active sessions & credentials. |
| `POST /v1/users/{id}:setPassword` | Superuser (`!is_agent`) | Sets/rotates a user's password directly (`{ password, revoke_sessions? }`). |
| `POST /v1/users/{id}:createPasswordResetToken` | Superuser (`!is_agent`) | Mints a 30-minute one-time reset token for out-of-band delivery (`{ token, expire_time }`). |
| `POST /v1/users/{id}:createInvite` | Superuser (`!is_agent`) | Mints an `invite_only` registration token (optionally bound to an email). |
| `POST /v1/users/{id}:revokeSessions` | Self or Superuser | Revokes all active tokens for `users/{id}`, terminating live SSE & MCP streams immediately. |
| `POST /v1/users/{id}:impersonate` | Superuser (`!is_agent`) | Mints a short-lived (default 15m, max 1h), audited `impersonation` session token for `users/{id}` to test/debug RLS & app flows without knowing their password. |

---

## 5. Agentic Security Guardrails

1. **Zero silent superuser delegation to agents:**
   - MCP OAuth 2.1 connections and `apps/*` tokens always run with `is_superuser = false` and `is_agent = true`.
   - Even if a superuser creates an agent token, that token only holds the explicit scopes and optional CEL constraint granted at mint time.
2. **Hard `is_agent` blocklist on privileged auth routes:**
   - Every `/v1/superusers*`, `/v1/auth/settings`, `:changePassword`, `:setPassword`, `:createPasswordResetToken`, `:impersonate`, and passkey-enrollment route checks `!actor.is_agent` and returns `403 PermissionDenied` for agents.
3. **Auditability & Kill Switch:**
   - Every sign-up, password sign-in, failed login, password reset, impersonation, and session revocation is logged to `auth_events`.
   - Calling `:revokeSessions` or setting `disabled: true` immediately terminates open `GET /v1/changes:stream` and `GET /mcp` SSE streams on the next event or keepalive check.

---

## 6. CLI & Headless Bootstrap

### Environment Variables (Docker / CI / Automation)
When `homebase serve` starts with `HOMEBASE_SUPERUSER_EMAIL` and `HOMEBASE_SUPERUSER_PASSWORD` set, it idempotently upserts that superuser before serving HTTP (never printing the password).

### `homebase` CLI Commands
```sh
homebase superuser create --email admin@example.com --password '...' [--name "Alex"] [--db <path>]
homebase superuser upsert --email admin@example.com --password '...' [--name "Alex"] [--db <path>]
homebase superuser list [--db <path>] [--json]
homebase superuser delete <email-or-id> [--db <path>]

homebase login --hub http://localhost:8787 --email admin@example.com --password '...'
```

---

## 7. Homestead Edition Layering

| Setting / Capability | Homebase (Standalone BaaS) | Homestead (Household Platform) |
| --- | --- | --- |
| Built-in auth principal | `superusers` + `users` | `superusers` + `users` |
| `people` collection | **Not registered** | Homestead household profile collection (birthday, relationship, emergency notes, field-redaction preset) |
| Default `signup_mode` | `"open"` | `"invite_only"` |
| Default Console login | Email + Password (with Passkey option) | Passkey + Email/Password + local desktop sign-in |
| First-run flow | Create superuser (`POST /v1/superusers:bootstrap`) or CLI/env | Household setup creates operator superuser + household profile |

---

## 8. Phase 2 Roadmap (Next)

1. **External OAuth2 / OIDC for `users`:** Google, GitHub, Apple, and generic OIDC providers configured in `auth_settings.oauth_providers`, backed by an `auth_oauth_identities` table (never enabled for `superusers`).
2. **OAuth 2.0 Device Authorization Grant (RFC 8628):** Headless CLI & background agents request scoped, time-bounded delegated tokens via a short human approval code (`ABCD-1234`) in the Console without ever seeing a password.

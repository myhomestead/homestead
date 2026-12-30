---
name: homestead-auth-and-invites
description: Implements Homestead Auth v2 sign-in/sign-up, delegated user invites with initial groups and metadata, auth lifecycle hooks for transactional email delivery, separate-origin CORS (--cors-origins), and Cloudflare R2 / S3 blob storage.
---

Use this skill when setting up user onboarding, invite-only apps, transactional invite/password-reset emails, split frontend/backend CORS hosting, or external S3/R2 blob storage on Homestead.

## 1. Auth v2 Architecture

- **Isolated `superusers` vs. end-user `users`:** Operators authenticate via `/v1/superusers:*` (`__Host-hs_admin` cookie in the Admin Console). Application end-users live in the built-in `users` AEP collection and authenticate via `/v1/auth:*` (`__Host-hs_session` cookie or Bearer token).
- **Signup modes (`auth.signup_mode`):** `open`, `invite_only`, or `closed`.
- **Hard `is_agent` blocklist:** Every auth admin route (`/v1/superusers*`, `/v1/auth/settings`, `:createInvite`, `:setPassword`, `:impersonate`, passkeys) rejects `actor.is_agent == true` with `403 Forbidden`.

## 2. Delegated User Invites, Initial Groups & Metadata

In `invite_only` mode, superusers, `groups/admins`, and **group managers** (`role: "manager"` on a group) can mint invites directly—no superuser proxy needed:

```ts
const invite = await hs.auth.createInvite({
  email: "jordan@gracecommunity.org",
  groups: ["groups/role-member"], // caller must be a manager of each group (or global admin)
  metadata: {
    church_name: "Grace Community",
    member_path: "churches/grace/members/mb_jordan",
  }, // optional JSON object, max 4 KB
  ttl_seconds: 7 * 24 * 3600,
});

// List pending/accepted/expired invites (never returns raw tokens)
const invites = await hs.auth.listInvites();

// Revoke an unconsumed invite
await hs.auth.revokeInvite(invite.id);
```

When the invitee signs up via `hs.auth.signUp({ email, password, display_name, invite_token })` (or OAuth with `invite_token`):
1. Homestead atomically creates `users/{id}`, marks the invite consumed, and adds `users/{id}` to all `invite.groups`.
2. Homestead enqueues `users` `after_create` hooks with `invite: { id, groups, metadata }` attached to the payload—so your worker can automatically link `members/mb_jordan.user_path = "users/..."` without any custom `/api/claim-invite` glue.

## 3. Auth Lifecycle Hooks (Email Delivery Without Built-in SMTP)

Homestead does not embed SMTP credentials. Instead, declare async hooks on `collection: "auth"` and deliver emails via a Pull Worker or HMAC-signed HTTP webhook (Resend, Postmark, SendGrid, SES, Cloudflare Email Service, or a dev logger):

```yaml
workers:
  mailer:
    display_name: Transactional Mailer

hooks:
  send-invite-email:
    collection: auth
    event: auth_invite_created
    worker: mailer
    token_mode: none
  send-reset-email:
    collection: auth
    event: auth_password_reset_requested
    worker: mailer
    token_mode: none
  link-member-on-signup:
    collection: users
    event: after_create
    worker: mailer
    token_mode: scoped
    token_scopes: ["churches/members:write"]
```

Handle them in `@myhomestead/sdk`:

```ts
const worker = hs
  .worker("mailer", { token: process.env.HOMESTEAD_WORKER_TOKEN! })
  .onAuthInviteCreated(async (ctx) => {
    const inviteUrl = `${APP_URL}/signup?token=${encodeURIComponent(ctx.verification_token)}`;
    await sendEmail({
      to: ctx.email!,
      subject: `You're invited to ${ctx.metadata.church_name ?? "our app"}`,
      html: `<a href="${inviteUrl}">Accept invitation</a>`,
    });
    return { delivered: true };
  })
  .onAuthPasswordResetRequested(async (ctx) => {
    const resetUrl = `${APP_URL}/reset-password?token=${encodeURIComponent(ctx.verification_token)}`;
    await sendEmail({
      to: ctx.email!,
      subject: "Reset your password",
      html: `<a href="${resetUrl}">Reset password</a>`,
    });
    return { delivered: true };
  })
  .afterCreate("users", async (ctx) => {
    const invite = ctx.invite as { metadata?: { member_path?: string } } | undefined;
    if (ctx.hs && invite?.metadata?.member_path) {
      await ctx.hs.update(invite.metadata.member_path, { user_path: ctx.path });
    }
    return { linked: true };
  });

await worker.start();
```

### Auth hook security guardrails

- Supported events: `auth_invite_created`, `auth_password_reset_requested`, `auth_email_verification_requested`.
- The one-time secret is in `ctx.verification_token` (kept separate from `ctx.hs` API Bearer token so `token_mode: scoped` works without collision).
- `GET /v1/invocations` and `GET /v1/invocations/{id}` always mask `verification_token` as `"[redacted]"`.
- On terminal completion (`succeeded`, `dead_letter`, `failed`, `timed_out`), Homestead scrubs `verification_token` from SQLite `payload_json` (and blocks `:replay` on scrubbed auth invocations).
- `transport: "ai"` is rejected on `auth_*` hooks so tokens are never sent to LLMs.
- Enabling an `auth_password_reset_requested` hook automatically suppresses Homestead's `stderr` password-reset token log fallback while keeping `POST /v1/auth:requestPasswordReset` uniform (`200 { requested: true }`).

## 4. Production Hosting: Separate-Origin CORS & R2/S3 Blobs

### Separate-origin frontend SPA (`--cors-origins`)

When hosting your SPA on a separate domain (e.g., Cloudflare Pages or Vercel) calling Homestead directly with Bearer tokens:

```sh
homestead serve \
  --listen 127.0.0.1:8787 \
  --origin https://api.example.com \
  --cors-origins https://app.example.com,https://staging.example.com
```

Or set `HOMESTEAD_CORS_ORIGINS`. Wildcards (`*`) are rejected and CORS stays strictly Bearer-only (`Access-Control-Allow-Credentials` is never set).

### Cloudflare R2 / S3 blob storage

Offload uploaded files to R2 or any S3-compatible bucket while keeping SQLite metadata, Permissions v2 authorization, `Range` streaming, and deduplication:

```sh
export HOMESTEAD_BLOB_BACKEND=r2
export HOMESTEAD_BLOB_S3_BUCKET=my-app-blobs
export HOMESTEAD_BLOB_S3_ENDPOINT=https://<account-id>.r2.cloudflarestorage.com
export HOMESTEAD_BLOB_S3_REGION=auto
export HOMESTEAD_BLOB_S3_PREFIX=prod/blobs
export HOMESTEAD_BLOB_S3_ACCESS_KEY_ID=<key-id>
export HOMESTEAD_BLOB_S3_SECRET_ACCESS_KEY=<secret>

homestead serve --listen 127.0.0.1:8787 --origin https://api.example.com
```

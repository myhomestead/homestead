# Security Policy

Homestead stores private household records, documents, receipts, passkeys, and encrypted backups. We take security issues seriously.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately via GitHub Security Advisories:
- Go to **Security → Advisories → New draft security advisory** on [myhomestead/homestead](https://github.com/myhomestead/homestead/security/advisories/new).

Include as much detail as possible:
- Affected component (`homestead-hub`, `homestead-core`, `desktop-macos`, `homestead-cli`, `homestead-client`, `sdk/js`, or an example app/source).
- Steps to reproduce or a proof of concept.
- Expected security boundary vs. observed behavior.

## Security Model Overview

- **Local-first storage:** All data lives in a local SQLite database and content-addressed blob directory on your machine.
- **Zero-network app isolation:** Installed web apps run on separate origins with strict CSP (`connect-src` restricted to the hub API) and QuickJS handlers have no network access.
- **One-way source airlock:** Ingestion source plugins run in a restricted runtime with host-level network allowlists and SSRF checks, emitting only typed items to app intake handlers.
- **Default-deny remote access:** When a remote front door (Cloudflare Tunnel or relay) is enabled, admin control-plane routes remain local-only by default (`apps_and_shares`), and sensitive remote actions require WebAuthn passkey step-up confirmation.
- **Encrypted backups:** Backups are encrypted client-side with ChaCha20-Poly1305 using a key derived via Argon2id from your emergency recovery key.

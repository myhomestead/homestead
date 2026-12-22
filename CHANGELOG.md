# Changelog

All notable changes to Homestead will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Single-binary Rust BaaS (`homestead`) backed by SQLite with dynamic collections, AEP REST API, live OpenAPI 3.1 (`/v1/openapi.json`), real-time SSE streams, revisions, links, blobs, and hybrid FTS5 + semantic search.
- Auth v2 with isolated `superusers`, built-in `users` collection, Argon2id email/password login, WebAuthn passkeys, external OAuth2/OIDC providers, and RFC 8628 device authorization flow.
- Permissions v2 with nested `groups`, `grants`, tri-state collection CEL policies (`allow`, `require_proposal`, `deny`), per-field read redaction, token attenuation, and `POST /v1/policies:explain`.
- Human-in-the-loop Proposals & AEP-151 Long-Running Operations (`202 Accepted`), approval review UI, and `recheck_on_approval` hooks.
- Streamable HTTP MCP server (`/mcp`) with OAuth 2.1, dynamic collection/action tools, live SSE resource subscriptions, and cross-surface `actor.is_agent` enforcement.
- Language-agnostic Lifecycle Hooks & typed Custom Actions via outbound Pull Workers and signed HTTP webhooks, backed by a transactional outbox and dead-letter replay.
- Embeddable Rust library API (`homestead-server`: `Homestead::builder`, `HomesteadHandle`, local hooks/actions, MCP extensions).
- JavaScript/TypeScript Client SDK (`@myhomestead/sdk`) with offline sync, SSE `watch()`, Auth v2 helpers, Pull Worker runner, and live `homestead typegen`.
- Brokered local-first AI service (Ollama / LM Studio and optional cloud providers) with privacy locks and daily quotas.
- Encrypted deduplicated backups (`.hsbackup`) with emergency recovery keys, verification, and restore.
- Embedded React + Tailwind v4 Console UI and thin SwiftUI macOS menu-bar runner (`desktop-macos/`).
- Runnable flagship example (`examples/expense-approval-agent`) and public documentation site (`myhomestead.dev`).
- CLI `--version` / `-V` flag, multi-stage `Dockerfile`, cross-platform release workflow, and MIT `LICENSE` + `SECURITY.md` + `CONTRIBUTING.md`.

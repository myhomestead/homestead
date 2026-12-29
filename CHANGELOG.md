# Changelog

All notable changes to Homestead will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0] - 2026-12-29

### Added

- OAuth 2.1 `propose` scopes, self-explain policy support (`explain_policy`), and permission-filtered MCP discovery (`tools/list`, `resources/list`, `describe_homestead`) (#145).
- Agent-complete `homestead.yaml` Blueprints, CLI (`homestead context`, `homestead explain`, `homestead token attenuate`), and expanded 36-tool MCP catalog (`batch_get`, `list_revisions`, `list_blobs`, `inspect_blob`, `upload_blob`, `create_link`, `delete_link`, `undelete_record`, `attenuate_token`, `ai_generate`, `list_blueprints`, `plan_blueprint`, `propose_blueprint`, plus declarative `mcp_prompts`) (#146).
- Proactive cron schedules (`schedules/{id}`, `homestead schedule`), zero-worker AI hooks/actions/schedules (`--ai-prompt` / `transport: "ai"`), proposal lifecycle hooks (`after_proposal_create`, `after_proposal_decide`), and an OpenAI-compatible AI proxy (`/v1/ai/openai/v1/models`, `/v1/ai/openai/v1/chat/completions`) (#147).
- Human-in-the-loop proposal revision loop (`:requestChanges`, `:revise`, `revise_proposal` MCP tool, `needs_revision` status), 1-click proposal undo (`:undo`, `homestead proposal undo`), runtime agent guardrails (global `active` / `propose_only` / `read_only` / `paused` kill switch and per-agent write/delete velocity limits via `homestead guardrails`), and the **Agent Activity** Console view (`#/activity`) (#148).
- Multi-tenant human proposal approvals supporting group managers (`role: "manager"`), per-collection `policy.approve.{allow,deny}` CEL rules, and `?can_decide=true` reviewer queues (#149).

### Changed

- Overhauled documentation guides, `llms.txt` sync, `myhomestead.dev` landing & comparison pages, README, and repository templates for launch (#150, #151, #152).
- Enabled OIDC Trusted Publishing for crates.io and npm in `publish-packages.yml` (#153).

## [0.2.0] - 2026-12-26

### Added

- Nested collection hook paths (`users/notes`, etc.) and richer SQL filter operators (`.contains()`, `.startsWith()`, `.endsWith()`, `in`, `has()`) (#140).
- Native schema field defaults (`default`, `default_now`), `kind: "integer"`, JSON Schema constraints (`minimum`, `maximum`, `exclusive_minimum`, `exclusive_maximum`, `multiple_of`, `min_length`, `max_length`, `pattern`, `min_items`, `max_items`, `unique_items`), and `immutable: true` fields across REST, CEL, OpenAPI 3.1, MCP, TypeScript codegen, and Console UI (#141).
- Non-agent proposal capability scopes (`proposals:read`, `proposals:decide`), first-class `proposals` SSE stream, `homestead proposal` CLI subcommands, macOS menu-bar notification app, and Slack Socket Mode approval bot (#142).
- Declarative `homestead.yaml` Blueprints (`homestead up`, `dev`, `apply`, `export`, `blueprint`, `/v1/blueprints*`) and hardened static frontend hosting (`--public-dir`, Console at `/_/`, and origin-isolated Blueprint UIs) (#143).
- Admin Console (`hs_admin`) vs. hosted app (`hs_session`) cookie isolation, opt-in anonymous CEL policies (`actor.is_authenticated`), and zero-config browser `createClient()` in `@myhomestead/sdk` (#144).
- Redesigned Console UI using shadcn/ui with split-tree data explorer and type-aware `SchemaForm` (#138, #139).

## [0.1.0] - 2026-12-23

Initial public release of Homestead.

### Added

- Single-binary Rust BaaS (`homestead`) backed by SQLite with dynamic collections, AEP-compliant top-level and nested sub-collections, live OpenAPI 3.1 (`/v1/openapi.json`), real-time SSE streams, revisions, links, and blobs.
- Unified search engine combining FTS5 full-text search, hybrid CEL-filtered retrieval, async binary chunked vector embeddings, and ergonomic MCP search tools.
- Auth v2 with isolated `superusers`, built-in `users` collection, Argon2id email/password login, WebAuthn passkeys, external OAuth2/OIDC providers, and RFC 8628 device authorization flow.
- Permissions v2 with nested `groups`, `grants`, tri-state collection CEL policies (`allow`, `require_proposal`, `deny`), per-field read redaction, token attenuation, and `POST /v1/policies:explain`.
- Human-in-the-loop Proposals & AEP-151 Long-Running Operations (`202 Accepted`), approval review UI, and `recheck_on_approval` hooks.
- Streamable HTTP MCP server (`/mcp`) with OAuth 2.1, dynamic collection/action tools, live SSE resource subscriptions, and cross-surface `actor.is_agent` enforcement.
- Language-agnostic Lifecycle Hooks & typed Custom Actions via outbound Pull Workers and signed HTTP webhooks, backed by a transactional outbox and dead-letter replay.
- Embeddable Rust library API (`homestead-server`: `Homestead::builder`, `HomesteadHandle`, local hooks/actions, MCP extensions).
- JavaScript/TypeScript Client SDK (`@myhomestead/sdk`) with offline sync, SSE `watch()`, Auth v2 helpers, Pull Worker runner, and live `homestead typegen`.
- Brokered local-first AI service (Ollama / LM Studio and optional cloud providers) with privacy locks and daily quotas.
- Encrypted deduplicated backups (`.hsbackup`) with emergency recovery keys, verification, and restore.
- Embedded React + Tailwind v4 Console UI, runnable flagship example (`examples/expense-approval-agent`), and public documentation site (`myhomestead.dev`) with `llms.txt` / `llms-full.txt`.
- Multi-platform CLI & package distribution: GitHub Releases (macOS, Linux, Windows), Homebrew tap, Scoop bucket, crates.io + `cargo-binstall`, npm (`@myhomestead/sdk`), multi-arch Docker/GHCR images (`linux/amd64`, `linux/arm64`), Nix flake, and shell/PowerShell installers.

[Unreleased]: https://github.com/myhomestead/homestead/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/myhomestead/homestead/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/myhomestead/homestead/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/myhomestead/homestead/releases/tag/v0.1.0

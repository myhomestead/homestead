# Contributing to Homestead

Thanks for your interest in contributing to Homestead!

## Architecture Overview

Before making changes, read [`docs/architecture.md`](docs/architecture.md) and [`CLAUDE.md`](CLAUDE.md) for the crate layout and core invariants:

- `crates/core` — SQLite store, dynamic schemas, FTS5 + semantic search, CEL filters & Permissions v2, Auth v2, Proposals/LROs, Hooks/Actions/Workers, and encrypted backups.
- `crates/server` — Embeddable Axum server: AEP REST API, live OpenAPI 3.1, SSE change streams, Streamable HTTP MCP server, brokered AI, and embedded Console UI.
- `crates/homestead` — Single-binary server & CLI (`homestead`).
- `web` — React + Vite + Tailwind v4 source for the embedded Console UI (compiled into `crates/server/console/`).
- `sdk/js` — Zero-dependency JavaScript/TypeScript Client SDK.
- `desktop-macos` — Thin SwiftUI macOS menu-bar runner supervising `homestead serve`.
- `website` — Public documentation and landing site (Astro + Starlight).
- `examples/expense-approval-agent` — Runnable flagship end-to-end demo.

## Design Invariants

- Follow the [AEP](https://aep.dev) API conventions (`snake_case`, `_time` timestamps, lowercase IDs starting with a letter).
- Keep `users` and `blobs` as the only built-in data primitives; never hardcode domain collections.
- Route all mutations through `Store` so changes hit the transactional log, SSE streams, hooks, and proposal checks.
- Keep user-facing UI copy saying **Homestead** (not "hub" or "Homebase").

## Running Checks Locally

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build -p homestead-cli --bin homestead && node --test examples/expense-approval-agent/demo.test.mjs
npm --prefix web run typecheck && npm --prefix web run build:console
npm --prefix sdk/js test && make lint-js
node --test e2e/harness.test.mjs
npm --prefix website run build
```

On macOS (when changing `desktop-macos/` or server API shapes):

```sh
cargo build -p homestead-cli --bin homestead
swift build --package-path desktop-macos
HOMESTEAD_LIVE_HUB_TEST=1 swift test --package-path desktop-macos
```

## Pull Requests

1. Branch off `main` with a focused change and tests covering the new behavior or bug fix.
2. If you modify `web/`, commit the rebuilt embedded assets in `crates/server/console/`.
3. If you update documentation, edit the source guides in `docs/` (the `website/` docs pages are generated from `docs/` at build time).
4. Ensure all CI checks pass before requesting review.

## Security Issues

For security vulnerabilities, see [`SECURITY.md`](SECURITY.md) instead of opening a public issue.

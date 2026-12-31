# Contributing to Homestead

Thanks for contributing to Homestead. Browse open [`good first issue`](https://github.com/myhomestead/homestead/labels/good%20first%20issue) tickets or open a topic in [GitHub Discussions](https://github.com/myhomestead/homestead/discussions) before starting a large change.

## Architecture overview

Before editing code, read [`docs/how-it-works.md`](docs/how-it-works.md) and [`CLAUDE.md`](CLAUDE.md) for the crate map and core invariants:

- **`crates/core`.** SQLite store, dynamic schemas, FTS5 and semantic search, CEL filters, Permissions v2, Auth v2, Proposals and Operations, guardrails, Blueprints, hooks, actions, schedules, and encrypted backups.
- **`crates/server`.** Embeddable Axum server providing AEP REST, live OpenAPI 3.1, SSE change streams, Streamable HTTP MCP, brokered AI, static hosting, and the embedded Admin Console.
- **`crates/homestead`.** Single-binary server and CLI (`homestead`).
- **`web`.** React, Vite, and Tailwind v4 source for the embedded Admin Console (compiled into `crates/server/console/`).
- **`sdk/js`.** Zero-dependency JavaScript and TypeScript client SDK (`@myhomestead/sdk`).
- **`desktop-macos`.** SwiftUI macOS menu-bar runner supervising `homestead serve`.
- **`website`.** Public landing site and Starlight documentation (`myhomestead.dev`).
- **`examples/expense-approval-agent`.** Runnable flagship end-to-end demo.

## Design invariants

- Follow [AEP](https://aep.dev) API conventions (`snake_case`, `_time` timestamps, lowercase IDs starting with a letter).
- Keep `users` and `blobs` as the only built-in collections. Never hardcode domain-specific collections in core crates.
- Route all mutations through `Store` so every write hits the transactional log, SSE streams, hooks, and proposal checks.
- Keep user-facing UI and documentation copy referring to **Homestead** (not "hub" or "Homebase").

## Running checks locally

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build -p homestead-cli --bin homestead && node --test examples/expense-approval-agent/demo.test.mjs
npm --prefix web run typecheck && npm --prefix web run build:console
npm --prefix sdk/js test && make lint-js
node --test e2e/harness.test.mjs
npm --prefix website run build
```

On macOS, when changing `desktop-macos/` or server API shapes:

```sh
cargo build -p homestead-cli --bin homestead
swift build --package-path desktop-macos
HOMESTEAD_LIVE_HUB_TEST=1 swift test --package-path desktop-macos
```

## Pull requests

1. Branch off `main` with a focused change and tests covering the new behavior or fix.
2. If you modify `web/`, commit the rebuilt embedded assets in `crates/server/console/`.
3. If you update documentation, edit the source guides in `docs/` (`website/` generates Starlight MDX and `llms.txt` from `docs/` during build).
4. Confirm all CI checks pass before requesting review.

## Security issues

Report security vulnerabilities privately using [`SECURITY.md`](SECURITY.md) instead of opening a public issue.

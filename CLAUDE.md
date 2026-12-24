# Working in this repo

- Read `docs/architecture.md` first. It explains the single-binary Homestead BaaS architecture and how the crates fit together.
- The API follows AEP (https://aep.dev). New endpoints should use AEP standard or custom methods, AEP field names (`snake_case`, `_time` for timestamps), and lowercase IDs that start with a letter.
- `users` (and `blobs` for files) are the only built-in data primitives in `crates/core/src/schema.rs`. Superusers live in an isolated `superusers` table (`crates/core/src/auth_v2.rs`). Never add hardcoded domain collections; users create dynamic collections stored in SQLite.
- Every write goes through `Store` so it lands in the `changes` log, fires real-time SSE streams, and participates in hooks/proposals.
- User-facing Console UI copy says "Homestead" (never "hub" or "Homebase"). Code internals may use `Hub` for the server state struct.
- Before committing, run:
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - `npm --prefix web run typecheck && npm --prefix web run build:console`
  - `npm --prefix sdk/js test && make lint-js`
  - `node --test e2e/harness.test.mjs`
  - On macOS when changing `desktop-macos/` or server API shapes: `cargo build -p homestead-cli --bin homestead`, `swift build --package-path desktop-macos`, and `HOMESTEAD_LIVE_HUB_TEST=1 swift test --package-path desktop-macos`.

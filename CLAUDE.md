# Working in this repo

- Read `docs/architecture.md` first. It says what is built and how the pieces fit.
- The API follows AEP (https://aep.dev). New endpoints should use AEP
  standard or custom methods, AEP field names (`snake_case`, `_time` for
  timestamps), and lowercase IDs that start with a letter.
- `people` (and `blobs` for files) are the only built-in platform primitives in
  `crates/core/src/schema.rs`. Never add hardcoded domain types or starter
  schema templates; apps declare their own `collections` (stored dynamically in
  SQLite) and extend existing collections safely via additive fields or
  `ext.<app>` (never writing unowned top-level fields on another collection).
- Every write goes through `Store` so it lands in the `changes` log.
- User-facing text says "your Homestead," "invite" and "front door," never
  "hub." Code and docs say "hub" and "relay." Never show trusted/verified/unverified
  app badges in user-facing UI.
- Before committing, run `cargo test --workspace`,
  `cargo clippy --workspace --all-targets -- -D warnings`,
  `npm --prefix web run typecheck && npm --prefix web run build`,
  `npm --prefix sdk/js test && make lint-js`,
  `cargo run -p homestead-cli -- registry validate`, and (on macOS when changing
  `desktop-macos/` or hub API shapes) `swift build --package-path desktop-macos`
  and `swift test --package-path desktop-macos`.

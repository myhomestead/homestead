# Working in this repo

- Read `docs/architecture.md` first. It says what is built and what is next.
- The API follows AEP (https://aep.dev). New endpoints should use AEP
  standard or custom methods, AEP field names (snake_case, `_time` for
  timestamps), and lowercase IDs that start with a letter.
- Core types live in `crates/core/src/schema.rs`. Keep the set small, and put
  app-specific fields under `ext.<app>`, never at the top level.
- Every write goes through `Store` so it lands in the `changes` log.
- User-facing text says "your Homestead," "invite" and "front door," never
  "hub." Code and docs say "hub" and "relay."
- Before committing, run `cargo test` and `cargo clippy --all-targets`.

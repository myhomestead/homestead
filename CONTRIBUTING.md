# Contributing to Homestead

Thanks for helping improve Homestead!

## Before You Start

1. Read [docs/architecture.md](docs/architecture.md) and [CLAUDE.md](CLAUDE.md) for core design invariants:
   - The HTTP API follows [AEP](https://aep.dev) (`snake_case`, `_time` timestamps, lowercase letter-prefixed IDs).
   - `people` and `blobs` are the only built-in platform primitives; apps declare dynamic collections and mesh via bindings.
   - Every write goes through `Store` so revisions, undo, and sync stay consistent.
   - User-facing UI copy says **"your Homestead"**, **"invite"**, and **"front door"** (never "hub").
2. For security vulnerabilities, please follow [SECURITY.md](SECURITY.md) instead of opening a public issue.

## Local Setup

- **Rust:** `stable` toolchain via [rustup](https://rustup.rs)
- **Web UI (`web/`):** Node.js 22+ (`npm --prefix web ci`)
- **macOS Desktop (`desktop-macos/`):** macOS 14+ with Xcode Command Line Tools

Run `make help` to see common development targets (`make mac-dev`, `make web-dev`, `make hub-run`).

## Checks Before Opening a PR

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
npm --prefix web run typecheck && npm --prefix web run build
npm --prefix sdk/js test && make lint-js
cargo run -p homestead-cli -- registry validate
```

On macOS, if you modified `desktop-macos/` or hub API shapes:

```sh
swift build --package-path desktop-macos
swift test --package-path desktop-macos
```

If you edited any app under `examples/`, remember to update its `bundle_sha256` in `registry/apps/<id>.json` and `registry/index.json`, then verify with `cargo run -p homestead-cli -- registry validate`.

# Homestead for macOS (Thin Menu-Bar Runner)

Lightweight SwiftUI menu-bar runner and native Quick Start window for Homestead
on macOS 14+, supervising `homestead serve` in the background while keeping all
data, auth, permissions, hooks, actions, and remote-access management in the
Web Console and `homestead` CLI.

## What's included

- **Native Quick Start Window (`QuickStartView.swift`, pure SwiftUI — no `WKWebView`):**
  - **First-run setup:** Create your initial superuser (`POST /v1/superusers:bootstrap`)
    with email and password, or restore from a `.hsbackup` file / backup folder via
    a native macOS picker.
  - **3-step handoff:** Open the Data UI in your browser, copy the Claude Code MCP
    command or REST API URL, and toggle Start at Login / Keep Mac Awake / Recovery Key.
- **Menu Bar Tray (`MenuBarView.swift`):**
  - Status dot + server name + reachability/backup summary + 1-click Copy Address.
  - `Open Data UI` (`⌘O`), `Copy API URL`, `Copy MCP URL`, `Back Up Now`,
    `Settings…`, `Keep Mac awake while plugged in`, `Start at login`,
    `Quick Start…`, `Server Logs…`, Option-key (`⌥`) diagnostics, and
    `Quit Homestead` (`⌘Q`).
- **Process Supervision & Logs (`HubProcess.swift`, `HubLogsView.swift`):**
  - Supervises `homestead serve`, handles wake/network changes, and streams logs
    with live search and diagnostics copy.

Your Homestead data lives in `~/homestead/data/` by default (shared with
`homestead serve`; override with `HOMESTEAD_DIR`, `HOMESTEAD_DATA_DIR`, and
`HOMESTEAD_PORT` during development).

## Development & Tests

```sh
# Build homestead (debug) once so live Rust↔Swift contract tests run
cargo build -p homestead --bin homestead

# Run unit, snapshot render, and live Rust↔Swift integration tests
swift test --package-path desktop-macos

# Fast inner-loop debug app bundle
./desktop-macos/dev.sh --isolated
./desktop-macos/dev.sh --fresh

# Release .app bundle
./desktop-macos/build-app.sh
open desktop-macos/build/Homestead.app
```

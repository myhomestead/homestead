# Homestead for macOS (Menu-Bar Tray Utility)

Lightweight SwiftUI menu-bar companion and native Quick Start window for
Homestead on macOS 14+, supervising `homestead serve` in the background while
keeping all household management in the Web Console and `homestead` CLI.

## What's included

- **Native Quick Start Window (`QuickStartView.swift`, pure SwiftUI — no `WKWebView`):**
  - **First-run setup:** Name your Homestead, pick starter apps (`Documents`,
    `Grocery List`, `Recipes`, `Receipts`, `People`), optionally seed reversible
    sample items, or restore from a `.hsbackup` file / backup folder via a
    native macOS picker.
  - **3-step handoff:** Open your Homestead in Safari/Chrome, copy the Claude
    Code MCP command or open `~/homestead` in Finder, and toggle Start at
    Login / Keep Mac Awake / Recovery Key.
- **Menu Bar Tray (`MenuBarView.swift`):**
  - Status dot + Homestead name + reachability summary + 1-click Copy Address.
  - Quick-launch installed apps (`⌘1`–`⌘9`) directly in your browser.
  - `Open Homestead`, `Open Homestead Folder`, `Back Up Now`, `Web Settings…`,
    `Keep Mac awake while plugged in`, `Start at login`, `Quick Start…`,
    `Hub Logs…`, Option-key (`⌥`) diagnostics, and `Quit Homestead` (`⌘Q`).
- **Hub Supervision & Logs (`HubProcess.swift`, `HubLogsView.swift`):**
  - Supervises `homestead serve`, handles wake/network changes, and streams logs
    with live search and diagnostics copy.

Your Homestead workspace lives in `~/homestead/` by default (apps in
`~/homestead/apps/`, private vault database and files in `~/homestead/data/`,
shared with `homestead up`; override with `HOMESTEAD_DIR`,
`HOMESTEAD_DATA_DIR`, and `HOMESTEAD_PORT` during development).

## Development & Tests

```sh
# Build homestead (debug) once so live Rust↔Swift contract tests run
cargo build -p homestead-cli --bin homestead

# Run unit, snapshot render, and live Rust↔Swift integration tests
swift test --package-path desktop-macos

# Fast inner-loop debug app bundle
./desktop-macos/dev.sh --isolated
./desktop-macos/dev.sh --fresh

# Release .app bundle
./desktop-macos/build-app.sh
open desktop-macos/build/Homestead.app
```

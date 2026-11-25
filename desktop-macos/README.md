# Homestead for macOS (SwiftUI)

Native macOS menu bar app and Setup Assistant for Homestead, built with SwiftUI (macOS 14+) and backed by `homestead-hub`.

## What's included

- **Setup Assistant (`540 × 530`, hidden title bar, draggable background)**:
  - **Welcome**: pre-filled with your macOS user name, signature Homestead emblem, plus a sheet-attached Finder & drag-and-drop `Restore from Backup…` flow (also triggered by double-clicking any `.hsbackup` file in Finder).
  - **Starter Apps**: native inset list with colored SF Symbol app badges, animated one-click install, and haptic feedback.
  - **Connect Your Phone**: Retina CoreImage QR code using your Mac's direct home Wi-Fi IP, native `ShareLink` (AirDrop / Messages), animated Copy feedback, live connection detection with bounce animation, and native sheets for inviting others or enabling remote access.
  - **Backups & Recovery**: grouped macOS `Form` with recovery key copy + typeset Emergency Recovery Kit (`Save PDF…` & `Print…`), detected cloud folders + sheet-attached Finder folder picker, and Launch at Login (`SMAppService`).
- **Menu Bar Popover (`MenuBarExtra`)**: dynamic state icon, glanceable health line (Wi-Fi/Tailscale + last backup time), one-click address copy, quick-open installed apps with `⌘1`–`⌘9` shortcuts, Back Up Now, Connect a Phone, Keep Mac Awake while plugged in, Option-key (`⌥`) diagnostics menu (Hub Logs, Restart, Reveal Data Folder), Settings (`⌘,`), and Quit (`⌘Q`).
- **Native Settings (`⌘,`)**: General (with notifications & disk usage), Backups (history, Verify Latest, Reveal Folder), Network (copyable addresses + Phone QR popover), and About tabs.
- **Mac Craft**: dynamic Dock & `⌘Tab` presence while windows are open, automatic refresh on Mac wake and Wi-Fi changes, live Hub Logs window, and generated multi-resolution `AppIcon.icns`.

Data is stored in `~/Library/Application Support/dev.myhomestead.homestead2/` by default (override with `HOMESTEAD_DATA_DIR` and `HOMESTEAD_PORT` during development).

## Fast local development

### Inner loop (`dev.sh`)

`dev.sh` builds a debug `Homestead-Dev.app` bundle (with `Resources/Info.plist`, cached `AppIcon.icns`, and stable ad-hoc signing so macOS permissions don't churn across rebuilds) and relaunches it in ~1–2 seconds on warm builds:

```sh
# Standard debug build + launch (builds homestead-hub debug once if missing)
./desktop-macos/dev.sh

# Isolated dev data & port (won't touch your real Homestead DB or port 8787)
./desktop-macos/dev.sh --isolated

# Clean first-run onboarding test on port 18787
./desktop-macos/dev.sh --fresh

# Instant UI-only iteration against in-memory mock data (no hub needed)
./desktop-macos/dev.sh --mock --step=phone
./desktop-macos/dev.sh --mock --mock-state=error --open-setup
./desktop-macos/dev.sh --mock --open-logs

# Force rebuilding homestead-hub (debug) after Rust changes
./desktop-macos/dev.sh --with-hub --isolated
```

### Open in Xcode (with SwiftUI `#Preview`s)

First build the hub binary once (optional if only working in Previews):

```sh
cargo build -p homestead-hub
open desktop-macos/Package.swift
```

Select the **Homestead** scheme and press **Run (`⌘R`)**, or open any view file (`MenuBarView.swift`, `SetupAssistantView.swift`, `SettingsView.swift`, `HubLogsView.swift`, `QRCodeView.swift`) to use live `#Preview` canvases. `HubProcess` automatically finds the newest `target/debug/homestead-hub` or `target/release/homestead-hub` even when run from Xcode's DerivedData (or set `HOMESTEAD_HUB_BIN`).

### Tests & headless screenshots

```sh
# Unit, state-machine, and headless view render tests
# (also runs the live Rust↔Swift contract test if target/debug/homestead-hub exists)
swift test --package-path desktop-macos

# Require the live Rust↔Swift contract test
HOMESTEAD_LIVE_HUB_TEST=1 swift test --package-path desktop-macos

# Export PNG screenshots of every major screen + recovery-kit.pdf for visual review
HOMESTEAD_WRITE_SNAPSHOTS=/tmp/homestead-snapshots swift test --package-path desktop-macos --filter SnapshotRenderTests
```

### Release `.app` bundle

```sh
./desktop-macos/build-app.sh
open desktop-macos/build/Homestead.app
```

Set `HOMESTEAD_CODESIGN_IDENTITY="Developer ID Application: …"` to sign with a Developer ID certificate (defaults to ad-hoc signing with identifier `dev.myhomestead.homestead2`).

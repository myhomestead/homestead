# Homestead for macOS (SwiftUI)

Native macOS menu bar app and Setup Assistant for Homestead, built with SwiftUI (macOS 14+) and backed by `homestead-hub`.

## What's included

- **Setup Assistant (`540 × 480`, hidden title bar)**:
  - **Welcome**: pre-filled with your macOS user name (no "name your Homestead" prompt), plus a native Finder `Restore from Backup…` flow.
  - **Starter Apps**: native inset list with one-click install.
  - **Connect Your Phone**: Retina CoreImage QR code using your Mac's direct home Wi-Fi IP, native `ShareLink` (AirDrop / Messages), clickable link, live connection detection, and native sheets for inviting others or enabling remote access.
  - **Backups & Recovery**: grouped macOS `Form` with recovery key copy + native Print sheet, detected cloud folders + native Finder folder picker (`NSOpenPanel`), and Launch at Login (`SMAppService`).
- **Menu Bar Popover (`MenuBarExtra`)**: live status, quick-open installed apps, Connect a Phone, Open Web Console, Keep Mac Awake while plugged in, Settings (`⌘,`), and Quit.
- **Native Settings (`⌘,`)**: General, Backups, and Network tabs.

Data is stored in `~/Library/Application Support/dev.myhomestead.homestead2/` (the same folder as `desktop/`, so switching preserves your existing database).

## Build and run on macOS

### Option 1: Build a clickable `Homestead.app`

```sh
./desktop-macos/build-app.sh
open desktop-macos/build/Homestead.app
```

### Option 2: Open in Xcode

First build the hub binary once:

```sh
cargo build -p homestead-hub
```

Then open the Swift package in Xcode:

```sh
open desktop-macos/Package.swift
```

Select the **Homestead** scheme and press **Run (`⌘R`)**. `HubProcess` automatically finds `target/debug/homestead-hub` or `target/release/homestead-hub` (or you can set `HOMESTEAD_HUB_BIN`).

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

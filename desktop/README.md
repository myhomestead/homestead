# Homestead desktop app

The app a family installs. It runs your Homestead right on this computer,
keeps a tray icon while your Homestead is running, and opens the console in
a window.

- **First run:** it makes a new Homestead in the app's data folder and opens
  the guided setup wizard. The setup code is filled in for you.
- **After that:** the window opens already signed in as the first admin. It
  uses the local sign-in key kept beside the database, which works strictly
  from this computer (loopback-only).
- **Closing the window** keeps your Homestead running in the tray, so apps'
  schedules and shared pages keep working. Choose **Quit Homestead** from
  the tray to stop it.
- **Keep awake while plugged in:** toggle this option in the tray menu so
  your computer stays awake while plugged into power while allowing normal
  battery sleep (on macOS via `/usr/bin/caffeinate -s -w <pid>`, on Linux via
  `systemd-inhibit`, and on Windows via `SetThreadExecutionState`). Your
  choice is saved in `desktop-prefs.json` inside the data folder and cleaned
  up automatically when toggled off or on **Quit Homestead**.
- **Where data lives:**
  - macOS: `~/Library/Application Support/dev.myhomestead.homestead2/`
  - Windows: `%APPDATA%\dev.myhomestead.homestead2\`
  - Linux: `~/.local/share/dev.myhomestead.homestead2/`

  The folder holds `homestead.db`, its files folder, `homestead.db.local-key`,
  and `desktop-prefs.json`.
- **If 8787 is taken** by another copy serving the same Homestead, the
  window opens that one. If something else holds the port, the tray says so.

## Home Wi-Fi & remote access

Your Homestead listens on your home network (`0.0.0.0:8787`, falling back to
`127.0.0.1:8787` if LAN binding isn't available), while automatic local admin
sign-in stays strictly loopback-only.

- **Zero-typing Home Wi-Fi discovery:** while listening on Home Wi-Fi, your
  Homestead advertises `_homestead._tcp.local.` over mDNS (DNS-SD `PTR`,
  `SRV`, `TXT`, and `A` records). Native phone apps on the same home Wi-Fi
  discover your Homestead automatically without typing a URL or scanning a QR
  code, and immediately learn your HTTPS **front door** address if one is
  enabled.
- **Away from home:** turn on your **front door** (or Tailscale) in Settings
  to reach your Homestead over HTTPS from anywhere and invite family members.

## Download native installers

Pre-built native desktop installers are published to **GitHub Releases** on
release tags (`desktop-v*` or `v*`) by `.github/workflows/desktop-release.yml`:

- **macOS:** `.dmg` (universal Apple Silicon + Intel)
- **Windows:** `.msi` / installer `.exe`
- **Linux:** `.AppImage` and `.deb`

## Build from source

This is its own Cargo workspace, so the main workspace's `cargo test` doesn't
build a webview.

```sh
cd desktop
cargo run                    # debug build
cargo install tauri-cli --version '^2'
cargo tauri build            # native installers in target/release/bundle/
```

On Linux you need the WebKitGTK 4.1 (`libwebkit2gtk-4.1-dev`),
`libappindicator3-dev`, `librsvg2-dev`, and `patchelf` dev packages. On macOS
and Windows you need nothing extra.

The icons in `icons/` are placeholders. Run `cargo tauri icon <1024px.png>`
to make the full set, including `icon.icns` for macOS.

## Signing, notarization and updates

None of this is set up yet. Do it before any family outside ours installs
the app.

**macOS**
1. Get a Developer ID Application certificate from an Apple Developer
   account.
2. Set `APPLE_SIGNING_IDENTITY`, plus either `APPLE_ID`, `APPLE_PASSWORD`
   (an app-specific password) and `APPLE_TEAM_ID`, or an App Store Connect
   API key (`APPLE_API_ISSUER`, `APPLE_API_KEY`, `APPLE_API_KEY_PATH`).
3. `cargo tauri build` then signs the app with the hardened runtime and
   notarizes the `.dmg`.

**Windows**
1. Get an OV or EV code-signing certificate. An Azure Trusted Signing
   account also works.
2. Set `bundle.windows.certificateThumbprint`, or a `signCommand` that calls
   your signing tool, in `tauri.conf.json`.
3. Unsigned installers trigger SmartScreen warnings, which non-technical
   families shouldn't have to click through.

**Linux:** ship the AppImage and `.deb`. If you publish to a repo, sign it.

**Updates** use the Tauri updater plugin (`tauri-plugin-updater`):
1. `cargo tauri signer generate` makes an update key pair. Keep the private
   key out of the repo and set `TAURI_SIGNING_PRIVATE_KEY` in CI.
2. Put the public key and an HTTPS endpoint that serves `latest.json`
   (GitHub Releases works) under `plugins.updater` in `tauri.conf.json`.
3. Check at startup and once a day. Install when the tray menu says an
   update is ready, never mid-run, and take a backup of the database first.

Your Homestead's database migrates forward on open, so an update needs no
other step. Downgrading isn't supported.

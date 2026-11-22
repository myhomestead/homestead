# Homestead desktop app

The app a family installs. It runs the hub inside itself, keeps a tray
icon while the Homestead is running, and opens the console in a window.

- **First run:** it makes a new Homestead in the app's data folder and opens
  the setup screen. The setup code is filled in for you.
- **After that:** the window opens already signed in as the first admin. It
  uses the local sign-in key kept beside the database, which works only from
  this computer.
- **Closing the window** keeps your Homestead running, so apps' schedules
  and shared pages keep working. Choose **Quit Homestead** from the tray to
  stop it.
- **Where data lives:**
  - macOS: `~/Library/Application Support/dev.myhomestead.homestead2/`
  - Windows: `%APPDATA%\dev.myhomestead.homestead2\`
  - Linux: `~/.local/share/dev.myhomestead.homestead2/`

  The folder holds `homestead.db`, its files folder and `homestead.db.local-key`.
- **If 8787 is taken** by another copy serving the same Homestead, the
  window opens that one. If something else holds the port, the tray says so.

The hub listens on `127.0.0.1:8787` only. Phones and other computers reach
it through Tailscale or the front door, both of which give it HTTPS.
Passkeys need HTTPS or `localhost`, so plain-HTTP access over the local
network isn't offered.

## Build

This is its own Cargo workspace, so the hub's `cargo test` doesn't build a
webview.

```sh
cd desktop
cargo run                    # debug build
cargo install tauri-cli --version '^2'
cargo tauri build            # installers in target/release/bundle/
```

On Linux you need the WebKitGTK 4.1 and libayatana-appindicator dev
packages. On macOS and Windows you need nothing extra.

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

The hub's database migrates forward on open, so an update needs no other
step. Downgrading isn't supported.

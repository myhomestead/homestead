# Task 14: Zero-Typing Home Wi-Fi Discovery (`_homestead._tcp`) & Desktop Installers

Status: Pending
Depends on: [Task 08](./08-native-client-parity.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md)

## Goal
Make Homestead's native desktop app effortless to install and keep running, and let native phone apps on the same home Wi-Fi discover your Homestead automatically with **zero typing and zero QR code scanning**:
1. Advertise `_homestead._tcp.local` DNS-SD service records (`PTR`, `SRV`, `TXT`, `A`) from `crates/hub/src/lan.rs`.
2. Add `discover_local_homesteads(timeout_ms: u32)` to `clients/homestead-client` (exported to Swift/Kotlin via UniFFI) so native phone apps can show **"Found Ellis Homestead on your Wi-Fi — [Connect]"**.
3. Add a **"Keep computer awake while plugged in"** tray toggle to `desktop/src/main.rs` (preventing idle sleep on AC power while allowing battery sleep).
4. Add a GitHub Actions workflow (`.github/workflows/desktop-release.yml`) that builds native installers (macOS `.dmg`, Windows `.msi`, Linux `.AppImage`/`.deb`) on release tags (no Docker).

## Why
Step 0 for non-technical families is downloading a normal Mac/Windows installer, not running `cargo`. Once running at home, keeping the computer awake while plugged in avoids surprise "my app stopped working" moments, and `_homestead._tcp.local` discovery eliminates typing URLs on phones altogether.

## Changes Required

### 1. DNS-SD Service Advertisement (`crates/hub/src/lan.rs`)
Extend our zero-dependency RFC 6762/6763 mDNS responder in `crates/hub/src/lan.rs`:
- Answer `PTR` (type 12) queries for `_homestead._tcp.local.` with:
  - `PTR`: `_homestead._tcp.local.` → `<slug>._homestead._tcp.local.`
  - Additional `SRV` (type 33): priority 0, weight 0, port `<hub_port>`, target `<slug>.local.`
  - Additional `TXT` (type 16): `name=<Homestead Display Name>`, `origin=<lan_origin>` (and `front_door=<https_origin>` if a front door is active, so phones on Wi-Fi immediately learn the public HTTPS URL too!)
  - Additional `A` (type 1): `<slug>.local.` → `<lan_ip>`
- Also answer direct `SRV` and `TXT` queries for `<slug>._homestead._tcp.local.`.
- Add clean DNS-SD packet encoder + parser unit tests!

### 2. Local Discovery in `homestead-client` (`clients/homestead-client/src/discovery.rs`)
- Add a lightweight zero-dependency mDNS browser sending a single `_homestead._tcp.local.` `PTR` multicast query to `224.0.0.251:5353` and collecting responses up to `timeout_ms` (clamped 200ms..=5000ms).
- Export via UniFFI (`clients/homestead-client/src/lib.rs`):
  ```rust
  #[derive(Debug, Clone, PartialEq, uniffi::Record)]
  pub struct DiscoveredHomestead {
      pub display_name: String,
      pub address: String,        // prefers front_door https:// if advertised, else http://<slug>.local:<port>
      pub lan_address: String,    // http://<slug>.local:<port>
      pub front_door: Option<String>,
  }

  #[uniffi::export]
  pub fn discover_local_homesteads(timeout_ms: u32) -> Vec<DiscoveredHomestead>
  ```
- Pure packet parsing unit-tested against packets produced by `crates/hub/src/lan.rs`!

### 3. Desktop App Stay-Awake Toggle (`desktop/src/main.rs`)
- Add a **"Keep awake while plugged in"** `CheckMenuItem` to the system tray menu:
  - **macOS:** spawns/stops built-in `/usr/bin/caffeinate -s -w <pid>` (`-s` prevents system idle sleep **only while on AC power**, `-w <pid>` exits automatically if Homestead exits — zero external crates!).
  - **Linux:** spawns/stops `systemd-inhibit --what=idle --who=Homestead --why="Running your family's Homestead" --mode=block sleep infinity` when available (killed cleanly on toggle-off / Quit).
  - **Windows:** calls `SetThreadExecutionState` or keeps toggle cleanly gated.
- Persist preference in `<app_data_dir>/desktop-prefs.json` so it restores automatically on launch, and cleanly terminate any child inhibitor process on `Quit Homestead`.

### 4. Desktop App Release Workflow (`.github/workflows/desktop-release.yml`)
- Triggered on tags `desktop-v*` or `v*` (and `workflow_dispatch`).
- Matrix builds native Tauri bundles on GitHub-hosted runners:
  - `macos-latest` (Apple Silicon + Intel / universal `.dmg`)
  - `windows-latest` (`.msi` / NSIS installer)
  - `ubuntu-22.04` (`.AppImage` / `.deb`)
- Uploads artifacts to the GitHub Release via `tauri-apps/tauri-action` (no Docker files or images).
- Update `desktop/README.md` with clear download & build instructions.

## Acceptance Criteria
- `lan.rs` encodes valid RFC 6763 `PTR` + `SRV` + `TXT` + `A` DNS-SD responses for `_homestead._tcp.local.`, and `homestead-client`'s `parse_mdns_response` round-trips them cleanly into `DiscoveredHomestead` (preferring `front_door` HTTPS when advertised alongside `lan_address`).
- `desktop/src/main.rs` cleanly toggles stay-awake inhibitor and cleans up on Quit.
- `.github/workflows/desktop-release.yml` is valid YAML targeting macOS, Windows, and Linux native installers with no Docker.

## Tests
- Unit tests in `crates/hub/src/lan.rs` for `_homestead._tcp.local.` `PTR`/`SRV`/`TXT`/`A` query parsing and response generation.
- Unit tests in `clients/homestead-client/src/discovery.rs` verifying round-trip parsing of DNS-SD responses (both LAN-only and with `front_door` TXT attribute).
- Run `cargo test` and `cargo clippy --all-targets -- -D warnings`.

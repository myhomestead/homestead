# Getting Started with Homestead

This guide walks you through setting up your Homestead for the first time — from
launching the app to installing starter apps, connecting your family's phones,
and turning on automatic encrypted backups.

## 1. Install and launch

### macOS menu-bar app (recommended)

Download **Homestead** (`.dmg`) from **GitHub Releases** (or build locally from
[`desktop-macos/`](../desktop-macos/README.md)).

Open **Homestead**. It runs quietly in your menu bar and opens the Setup
Assistant already signed in on your Mac.

> **Tip:** Closing the window keeps your Homestead running in the background so
> your family's phones and apps keep working. Choose **Quit Homestead** from
> the menu bar when you actually want to stop it.
>
> If this Mac stays plugged in at home, turn on **Keep awake while plugged in**
> and **Start when I log in** from the menu bar so your Homestead stays
> reachable.

### Running from source (headless / home server)

To run `homestead-hub` on a home server, Mac mini, or Linux box:

```sh
cargo run -p homestead-hub -- --db homestead.db --listen 0.0.0.0:8787
```

On first run, it prints a one-time setup link in the terminal. Open that link
in your browser to complete initial setup and save your recovery key. (Use
`--listen 127.0.0.1:8787` only if you don't want phones on your home Wi-Fi to
reach it.)

## 2. First-run setup

The macOS Setup Assistant (or the web setup page at `#/setup` when running
headless) walks you through the essentials:

1. **Name your Homestead:** Pick a household name (for example, *Ellis
   Homestead*), choose an emblem and accent color, and create your admin
   profile.
2. **Install starter apps:** Pick from the built-in registry apps —
   **Documents**, **Grocery List**, **Recipes**, **Receipts**, and **People**.
   You can install, remove, or remix apps anytime from **Apps & Registry**.
3. **Connect your phone & invite family:**
   - **Your phone:** Scan the QR code while on the same home Wi-Fi, or approve
     a 6-digit pairing code.
   - **Family & guests:** Add people by name and role (**Admin**, **Family
     member**, or **Guest**) under **People & Invites**, then scan their QR
     code or send their invite link.
4. **Save your safety net:**
   - Pick an automatic backup folder (such as **iCloud Drive**, **Dropbox**,
     **Google Drive**, **OneDrive**, or an external drive) for daily encrypted,
     deduplicated backups.
   - Write down or print your one-time **emergency recovery key**
     (`XXXX-XXXX-…`). It's the only way to recover if you lose every device and
     the only way to decrypt your backups.

## 3. Choose how devices reach your Homestead

You can change remote access anytime under **Remote Access** (`#/front-door`):

| Option | Best for | What it needs |
| --- | --- | --- |
| **At Home Only** *(default)* | Keeping everything strictly on home Wi-Fi | Nothing — works automatically on your local network |
| **Tailscale** | Private encrypted access for your own devices without public exposure | Tailscale installed on this computer and family devices |
| **Cloudflare Tunnel** | Free public HTTPS on your own domain for family phones, guest links, and cloud MCP (`claude.ai`, `chatgpt.com`) | A domain on Cloudflare, scoped API token, and `cloudflared` |
| **E2E Encrypted Relay** | Public HTTPS where **TLS terminates on your computer at home** (the relay sees only ciphertext) | A shared relay link (`homestead-relay://…`) or your own `homestead-relay` server |

See [Remote Access & The Front Door](frontdoor.md) for setup details.

## Next steps

- Read the [User Guide](guide.md) to explore the console, starter apps,
  offline mode, guest sharing, and backups.
- Hit a snag? Check [Troubleshooting & FAQ](troubleshooting.md).
- Want to build or remix an app? See [Building Homestead apps](apps.md) or
  [AI Agents & MCP](agents.md).

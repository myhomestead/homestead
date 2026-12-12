# Getting Started with Homestead

This guide walks you through setting up your Homestead for the first time — from
launching the app to installing starter apps, connecting your family's phones,
and turning on automatic encrypted backups.

## 1. Install and launch

### Full-featured CLI (macOS & Linux — recommended)

Build or install `homestead-hub` and `homestead`, then start your Homestead:

```sh
cargo install --path crates/hub --path crates/cli
homestead up --open
```

`homestead up` stores your vault in the default data folder, listens on your
home Wi-Fi (`0.0.0.0:8787`), and opens first-run setup in your browser with
starter apps (**Documents**, **Grocery List**, **Recipes**) and optional sample
items ready to explore.

Once running, manage everything from either the Web Console or the CLI:

```sh
homestead login --hub http://localhost:8787
homestead status
homestead invite Sam          # link + scannable terminal QR code
homestead mcp                 # Claude Code / Cursor MCP snippet
homestead pull documents && cd documents && homestead dev
homestead backup
```

### macOS menu-bar tray utility (optional Mac companion)

Download **Homestead** (`.dmg`) from **GitHub Releases** (or build from
[`desktop-macos/`](../desktop-macos/README.md)). It opens a native **Quick
Start** window on first launch, then stays quietly in your menu bar with
**Keep Mac awake while plugged in**, **Start at login**, quick-open apps
(`⌘1`–`⌘9`), and **Hub Logs**.

> **Tip:** Starting on your MacBook is the fastest way to try Homestead and
> build apps. Once your household relies on it daily, leave it on an always-on
> Mac mini or move your encrypted backup to a Linux box (`homestead restore
> <backup>`) in two minutes.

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

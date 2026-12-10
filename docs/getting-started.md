# Getting Started with Homestead

This guide walks you through setting up your Homestead for the first time—from
launching the app to picking starter apps, connecting your phone, and turning on
automatic encrypted backups.

## 1. Install and launch

### macOS desktop app (Apple Silicon, macOS 14+)

Download `Homestead-macOS.dmg` from **GitHub Releases** (or build locally with
`./desktop-macos/build-app.sh`), drag **Homestead.app** into `/Applications`,
and open it.

Homestead runs quietly in your menu bar and opens the Setup Assistant already
signed in on your Mac.

> **Tip:** Closing the window keeps your Homestead running in the background so
> your family's phones and apps keep working. Choose **Quit Homestead** from
> the menu bar when you actually want to stop it.
>
> If this Mac stays plugged in at home, turn on **Keep awake while plugged in**
> and **Start when I log in** from the menu bar menu so your Homestead stays
> reachable.

### Running from source (macOS, Linux, Windows, or home server)

If you are running on Linux, Windows, an Intel Mac, or a headless home server,
build and run `homestead-hub` directly with Rust (`stable` toolchain):

```sh
cargo run --release -p homestead-hub -- --db homestead.db --listen 0.0.0.0:8787
```

On first run, it prints a one-time setup link in the terminal. Open that link
in your browser to launch the guided setup wizard. (Use `--listen 127.0.0.1:8787`
only if you don't want phones on your home Wi-Fi to reach it.)

## 2. Walk through the 3-step Setup Assistant

On first launch, Homestead walks you through three short steps:

### Step 1 — Make it yours
Pick a name for your Homestead (for example, *Ellis Homestead*), choose an
emblem and accent color, and create your admin profile. This branding carries
across your Home screen, phone icon, apps, and invite pages. (If you're moving
from another computer, you can also click **Restore from a backup** here.)

### Step 2 — Pick your starter apps
Choose a ready-made starter pack or individual apps in one click:
- **Paperwork Autopilot:** **Documents** + **Receipts** — drop medical bills or
  charitable letters once and track them automatically for HSA and taxes.
- **Kitchen & Groceries:** **Recipes** + **Grocery List** — save recipes, scale
  ingredients, and push them straight to your shared grocery list.

### Step 3 — Connect your phone (and optional remote access)
- **Your phone on Home Wi-Fi:** Scan the personal one-tap QR code on screen
  while connected to the same Wi-Fi network. No password needed—the wizard
  confirms the moment your phone connects.
- **Away-from-home access (optional):** Connect a free **Cloudflare Tunnel** on
  your own domain later under **Remote access**, or turn on **Tailscale**
  (Beta) if Tailscale is already running on this computer.

Click **Open your Homestead** to land on your Home Screen.

## 3. Set up your Safety Net (recommended right away)

After setup, open **Settings → Backups** (or the menu bar's **Backups**
section) to:
1. **Save your emergency recovery key:** Write down or print your one-time
   recovery key (`XXXX-XXXX-…`) and store it somewhere safe. It is the only way
   to sign back in if you lose every device and the only way to decrypt your
   backups.
2. **Enable off-site encrypted backups:** Pick a synced folder on this computer
   (**iCloud Drive**, **Dropbox**, **Google Drive**, or **OneDrive**) so daily
   encrypted backups automatically sync off this machine.
3. **Add a passkey:** Under **People and sharing**, save a passkey (Touch ID,
   Face ID, or browser passkey) when signed in over `localhost` or HTTPS.

## 4. Choose how phones reach your Homestead

Change how your Homestead is reached anytime under **Remote access**
(`#/front-door`):

| Option | Best for | What it needs |
| --- | --- | --- |
| **At Home Only** | Keeping everything strictly inside your house | Nothing—works automatically on home Wi-Fi via QR or 6-digit pairing |
| **Cloudflare Tunnel (Free Front Door)** | Family phones away from home, guest invite links, passkeys on phones, and cloud AI (`claude.ai`, `chatgpt.com`) | A domain on a free Cloudflare account + `cloudflared` (`brew install cloudflared`) |
| **Tailscale (Beta)** | Tech-friendly households already using Tailscale for Home Screen / admin access | Tailscale installed and signed in with MagicDNS + HTTPS enabled |

For full details—including the advanced self-hosted `homestead-relay` CLI—see
[Remote Access](frontdoor.md).

## Next steps

- Read the [User Guide](guide.md) to learn about the Universal Inbox, Sources,
  Data & Mesh, AI & Agents, People & Sharing, and Backups.
- Hit a snag? Check [Troubleshooting & FAQ](troubleshooting.md).
- Want to connect Claude or build your own app? See
  [AI Agents & MCP](agents.md) and [App Building Guide](building.md).

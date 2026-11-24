# Getting Started with Homestead

This guide walks you through setting up your Homestead for the first time—from
launching the app to connecting your phone, inviting your family, and turning
on automatic encrypted backups.

## 1. Install and launch

### Desktop app (recommended)

Download the installer for your computer from **GitHub Releases**:

- **macOS:** `.dmg` (Apple Silicon and Intel)
- **Windows:** `.msi` or `.exe`
- **Linux:** `.AppImage` or `.deb`

Open **Homestead**. It runs quietly in your menu bar or system tray and opens
your Homestead in a window, already signed in on this computer.

> **Tip:** Closing the window keeps your Homestead running in the background so
> your family's phones and apps keep working. Choose **Quit Homestead** from
> the tray menu when you actually want to stop it.
>
> If this computer stays plugged in at home, turn on **Keep awake while plugged
> in** and **Start when I log in** from the tray menu so your Homestead stays
> reachable.

### Running from source (headless / home server)

If you prefer running `homestead-hub` on a home server, Mac mini, or Linux box:

```sh
cargo run -p homestead-hub -- --db homestead.db --listen 0.0.0.0:8787
```

On first run, it prints a one-time setup link in the terminal. Open that link
in your browser to launch the guided setup wizard. (Use `--listen 127.0.0.1:8787`
only if you don't want phones on your home Wi-Fi to reach it.)

## 2. Walk through the setup wizard

On your first launch, Homestead walks you through four short steps with a live
preview of your Home screen:

### Step 1 — Make it yours
Pick a name for your Homestead (for example, *Ellis Homestead*), choose an
emblem and accent color, and create your admin profile. This branding carries
across your Home screen, phone icon, apps, and invite pages.

### Step 2 — Pick your first apps
Install ready-made starter apps in one click (like **Grocery List**,
**Receipts**, **Receipt Tagger**, or **Documents**), or write a wish for a
custom app you'd like an AI assistant to build for your household.

### Step 3 — Connect your phone & invite family
- **Your phone:** Scan the personal one-tap QR code on screen while connected
  to the same home Wi-Fi. No password needed—the wizard celebrates the moment
  your phone signs in.
- **Family members:** Add people by name and role (**Family member**,
  **Admin**, or **Guest**), then scan their QR code on their phone or send them
  their invite link.
- **Away-from-home access (optional):** If Tailscale is running on this
  computer, you can turn on Tailscale HTTPS in one click, paste a friend's
  shared front door link (`homestead-relay://…`), or configure a front door
  later under **Front door**.

### Step 4 — Set up your Safety Net
1. **Automatic off-site backups:** Homestead checks for synced cloud folders on
   your computer (**iCloud Drive**, **Dropbox**, **Google Drive**, or
   **OneDrive**). Pick one to save daily encrypted backups off this machine, or
   keep local backups for now.
2. **Emergency recovery key:** Write down or print your one-time recovery key
   and store it somewhere safe (like with your passports). It's the only way to
   get back in if you lose every device and the only way to decrypt your
   backups. Check the confirmation box once you've saved it.
3. **Passkey (optional):** If you're on `localhost` or HTTPS, you can save a
   passkey (Face ID, Touch ID, Windows Hello, or browser passkey) for quick
   sign-in later.

Click **Finish and go to Home** to open your Homestead.

## 3. Choose how phones reach your Homestead

You can change how your Homestead is reached anytime under **Front door** (or
**Settings → General**):

| Option | Best for | What it needs |
| --- | --- | --- |
| **Home Wi-Fi only** | Keeping everything strictly inside your house | Nothing—works automatically on your local network |
| **Home Wi-Fi over HTTPS** | Using passkeys and PWA install on phones at home without opening to the internet | Cloudflare DNS-only, a LAN DNS helper, or a local certificate |
| **Tailscale** | Tech-friendly households already using Tailscale | Tailscale installed on this computer and family devices |
| **Front door** | Inviting relatives and using apps from anywhere without VPNs | A shared front door link, Cloudflare Tunnel, or your own relay server |

For full details on remote access options, see [The front door](frontdoor.md).

## Next steps

- Read the [User Guide](guide.md) to learn about installing apps, using App
  Studio with AI assistants, sharing pages with guests, and managing backups.
- Hit a snag? Check [Troubleshooting & FAQ](troubleshooting.md).
- Want to build your own app? See [Building Homestead apps](apps.md) or
  [Building with agents](agents.md).

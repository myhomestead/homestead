# Troubleshooting & FAQ

Answers to the most common questions and snags when setting up or using your
Homestead.

---

## Connecting phones & remote access

### My phone can't reach my Homestead on home Wi-Fi
1. **Check that both devices are on the same Wi-Fi network** (not a guest Wi-Fi
   network or cellular data).
2. **If you're running `homestead-hub` from the terminal**, make sure you
   started it with `--listen 0.0.0.0:8787` instead of `127.0.0.1:8787`. (The
   desktop app listens on your local network automatically.)
3. **Check your computer's firewall:** Allow incoming connections on port
   `8787` (and mDNS UDP port `5353` for automatic Wi-Fi discovery) on your
   home network.
4. **Check that your computer is awake:** If your laptop went to sleep, phones
   won't be able to connect. In the desktop app's tray menu, turn on **Keep
   awake while plugged in**.

### Passkeys say "Passkeys need HTTPS" or fail to register
Browsers only allow passkeys on `http://localhost` or an **HTTPS** address—not
on plain `http://192.168.x.x:8787` or `http://<name>.local:8787`.

- **On home Wi-Fi right now:** You can still sign in with a one-tap invite QR
  code or a 6-digit Home Wi-Fi pairing code without a passkey.
- **To enable passkeys on phones:** Turn on **Cloudflare Tunnel** (or
  **Tailscale** Beta) under **Remote access** (`#/front-door`).
- **Just turned on Cloudflare Tunnel or Tailscale?** Open your new `https://…`
  address in your browser before adding a passkey—passkeys are bound to that
  exact address.

### My Homestead stopped working when I closed the desktop window
Closing the window hides it to your menu bar / system tray while keeping your
Homestead running. Click the Homestead tray icon to reopen the window. Only
choosing **Quit Homestead** from the tray menu stops the server.

---

## Sign-in, invites & lockouts

### A family member lost their phone or got signed out
Have an admin open **People and sharing**, select their profile, revoke the
lost device if needed, and create a fresh **invite** link or QR code. They tap
**Open** to sign back in immediately.

### I'm the admin and I lost every device
Use your **emergency recovery key** (`XXXX-XXXX-…`) on the sign-in screen
(**Lost every device? Use your recovery key**) from the computer running your
Homestead or on your home Wi-Fi. Once signed in, register a new passkey right
away.

### I forgot to save my recovery key during setup
If you're still signed in as an admin, open **Settings → Backups** and create a
new recovery key. Save or print it right away, then click **Back up now** so
your latest backup uses the new key. (Older backups encrypted with the previous
key can only be opened with that previous key.)

### An invite link says "This link no longer works"
Invites can expire or hit their device limit, or the admin may have revoked
them. Ask an admin to generate a fresh invite in **People and sharing**.

---

## Desktop app & data storage

### "Something else is using port 8787"
Another program (or another copy of `homestead-hub`) is already listening on
port `8787`. Stop the other process—or if running `homestead-hub` from the
command line, pass `--listen 0.0.0.0:8788` (or another free port).

### Where does Homestead store my data?
The macOS desktop app stores your database (`homestead.db`), uploaded files,
local sign-in key, and preferences in:

- **macOS desktop app:** `~/Library/Application Support/dev.myhomestead.homestead2/`
- **From source (`homestead-hub`):** wherever you point `--db` (default `./homestead.db` and `./homestead.db.files/`).

### How do I restore a backup onto a new computer?
1. Install and launch Homestead on the new computer (before completing
   first-run setup).
2. On the setup screen, choose **Restore from a backup**.
3. Select your encrypted backup file and enter your **emergency recovery key**.

For command-line restore options, see [Backups, recovery and moving](backups.md).

---

## AI & Agents

### Cloud AI assistants (`claude.ai`, `chatgpt.com`) can't connect to my MCP URL
Cloud web assistants run on external servers and cannot connect to
`http://localhost:8787/mcp`. To connect a cloud web assistant over MCP, set up
a **Cloudflare Tunnel** under **Remote access** (`#/front-door`) first so your
Homestead has a public `https://…/mcp` address. Local desktop tools (like
Claude Desktop, Claude Code, Codex, or Cursor on the same computer) can connect
directly to `http://localhost:8787/mcp`.

### In-app AI features aren't responding
Check **AI & Agents → In-App AI** (`#/ai`):
- Make sure at least one provider is configured (a running local Ollama / LM
  Studio server, or an optional Anthropic / OpenAI / Gemini API key).
- Click **Test** to confirm the provider is reachable.
- If you enabled **Local only** (globally or per app), cloud models are
  intentionally blocked until you start Ollama / LM Studio or relax the lock.

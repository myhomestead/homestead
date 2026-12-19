# Troubleshooting & FAQ

Answers to the most common questions and snags when setting up or using your
Homestead.

---

## Connecting phones & remote access

### My phone can't reach my Homestead on home Wi-Fi
1. **Check that both devices are on the same Wi-Fi network** (not a guest Wi-Fi
   network or cellular data).
2. **If you're running `homestead up` / `homestead serve` from the terminal**, make sure you
   started it with `--listen 0.0.0.0:8787` instead of `127.0.0.1:8787`. (The
   macOS menu-bar app listens on your local network automatically.)
3. **Check your computer's firewall:** Allow incoming connections on port
   `8787` (and mDNS UDP port `5353` for automatic Wi-Fi discovery) on your
   home network.
4. **Check that your computer is awake:** If your Mac went to sleep, phones
   won't be able to connect. In the menu bar popover, turn on **Keep awake
   while plugged in**.

### Passkeys say "Passkeys need HTTPS" or fail to register
Browsers only allow passkeys on `http://localhost` or an **HTTPS** address —
not on plain `http://192.168.x.x:8787` or `http://<name>.local:8787`.

- **On home Wi-Fi right now:** You can still sign in with a one-tap invite QR
  code or a 6-digit Home Wi-Fi pairing code without a passkey.
- **To enable passkeys on phones:** Turn on **Tailscale**, **Cloudflare
  Tunnel**, or **E2E Encrypted Relay** under **Remote Access** (`#/front-door`).
- **Just turned on remote access?** Open your new `https://…` address in your
  browser before adding a passkey — passkeys are bound to that exact address.

### My Homestead stopped working when I closed the desktop window
Closing the window keeps your Homestead running quietly in the menu bar. Click
the Homestead menu-bar icon to reopen it. Only choosing **Quit Homestead**
from the menu bar stops the server.

---

## Sign-in, invites & lockouts

### A family member lost their phone or got signed out
Have an admin open **People & Invites** (`#/people`), select their profile,
revoke the lost device (or click **Revoke all access**), and create a fresh
**invite** link or QR code. They tap **Open** to sign back in immediately.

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
Invites can expire (24 hours by default) or hit their device limit, or an admin
may have revoked them. Ask an admin to generate a fresh invite in **People &
Invites**.

---

## Desktop app & data storage

### "Something else is using port 8787"
Another program (or another copy of `homestead`) is already listening on
port `8787`. Stop the other process — or if running `homestead` from the
command line, pass `--listen 0.0.0.0:8788` (or another free port).

### Where does Homestead store my data?
Everything lives in one user-definable Homestead workspace folder — **`~/homestead/`**
by default (configurable via `--dir`, `HOMESTEAD_DIR`, or **Settings**):

- **`~/homestead/apps/`** — live source files for installed apps (and any new
  app folders you create for auto-discovery)
- **`~/homestead/data/`** — your private SQLite database (`homestead.db`),
  uploaded files (`homestead.db.files/`), local sign-in key, and local backups
  (gitignored by default via `~/homestead/.gitignore`)
- **`~/homestead/.homestead/`** — auto-generated `schema.json` and TypeScript
  definitions for coding agents
- **`~/homestead/.mcp.json`**, **`AGENTS.md`**, **`CLAUDE.md`**, and
  **`.agents/skills/`** — auto-provisioned context for Claude Code, Cursor, and
  Codex

### How do I restore a backup onto a new computer?
1. Install and launch Homestead on the new computer (before completing
   first-run setup).
2. On the setup screen, choose **Restore from a backup**.
3. Select your encrypted backup folder or `.hsbackup` file and enter your
   **emergency recovery key**.

For command-line restore options, see [Backups, recovery and moving](backups.md).

---

## AI & MCP

### Cloud AI assistants (`claude.ai`, `chatgpt.com`) can't connect to my MCP URL
Cloud web assistants run on external servers and cannot reach
`http://localhost:8787/mcp`. To connect a cloud web assistant over MCP, turn on
a **Cloudflare Tunnel** or **E2E Encrypted Relay** under **Remote Access** so
your Homestead has a public `https://…/mcp` address. Local desktop tools
(Claude Code, Claude Desktop, Codex, Cursor on the same computer) can connect
directly to `http://localhost:8787/mcp`.

### In-app AI features aren't responding
Check **AI & MCP** (`#/ai`):
- Make sure at least one provider is connected (a running local **Ollama** or
  **LM Studio** server, or an optional cloud API key).
- Click **Test** next to your configured model tier to confirm it's reachable.
- If you enabled **Local AI only** on that app, cloud models are intentionally
  blocked until you start Ollama / LM Studio or turn off the local-only lock.

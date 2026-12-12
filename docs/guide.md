# Using Your Homestead

This guide covers day-to-day life with your Homestead: launching household apps,
installing from the App Registry, browsing your data, inviting family and
guests, connecting AI assistants over MCP, and keeping encrypted backups.

## Home Screen (`#/`)

Your Home Screen is your family's daily app launcher:

- Open any installed app with one tap (they also work offline via the
  Homestead Web SDK and service worker cache, syncing changes back when you
  reconnect).
- Press **`⌘K`** (or **`Ctrl+K`**) in the admin console to search across every
  household collection using SQLite FTS5 or jump straight to any app or view.
- Click **Admin** (for admins) to open the 7-section admin console.

## Admin Console Navigation

The console is organized around seven focused sections:

### 1. Home (`#/admin`)
An at-a-glance overview of your Homestead: installed apps, household members,
storage and backup health, remote access status, and recent activity.

### 2. Apps & Registry (`#/apps`)
Browse and install starter apps and community registry apps in one click:

- **Documents:** Private household document vault with folders/collections,
  automatic AI classification (`classify` handler), full-text search, and
  one-click **Share Packet** guest surfaces for sending a curated bundle of
  documents (e.g. tax docs or trip paperwork) to someone outside your house.
- **Grocery List:** Shared household list with instant live sync across phones
  and offline editing in the store.
- **Recipes:** Save household recipes and push ingredients straight to your
  grocery list.
- **Receipts:** Track household and HSA/tax receipts with attached photos and
  totals.
- **People:** Manage household member details and profiles.

Every bundled app runs on an isolated zero-network origin, shows its exact
permissions and static security review notes before install, supports a per-app
**Local AI only** lock, and can be reversed with **1-click Undo**
(`POST /v1/apps/{id}:undoChanges`).

### 3. Data (`#/data`)
Browse every dynamic collection registered on your Homestead, inspect schemas
and record counts, view revision history, and export your entire household
database as JSON in one click. Your data always outlives any single app.

### 4. People & Invites (`#/people`)
- Add **Admins**, **Family members**, and **Guests**.
- Generate one-tap **QR codes** and **invite links** (the secret lives in the
  URL fragment so servers never see it).
- Manage passkeys, active devices, guest shares (**Surfaces**), and instant
  **Revoke all access** for lost phones.

### 5. AI & MCP (`#/ai`)
- **AI Assistants (MCP):** Connect Claude Desktop, Claude Code, ChatGPT,
  Gemini, or Cursor over OAuth 2.1 with per-collection **Read** / **Write**
  grants, optional `blobs:read`, and sandboxed **App Builder** tools. Update or
  revoke permissions inline anytime.
- **Personal Backend Kit:** Copy a live prompt describing your Homestead's
  collections and SDK (`GET /v1/homestead/backend-prompt`) to build custom apps
  in Claude Code, Cursor, or Codex.
- **In-App AI (`homestead.ai`):** Auto-detects local **Ollama** or **LM
  Studio** (free, private, zero API key) or accepts a single optional cloud API
  key (Anthropic, OpenAI, or Gemini) with per-app **Local AI only** locks and
  daily budgets.

### 6. Remote Access (`#/front-door`)
Choose how your household and extended family connect:
- **At Home Only** (home Wi-Fi QR & 6-digit pairing)
- **Tailscale** (1-click private encrypted mesh)
- **Cloudflare Tunnel** (free public HTTPS on your own domain)
- **E2E Encrypted Relay** (public HTTPS where TLS terminates on your computer
  at home — ideal for sharing sandboxed apps and guest surfaces with extended
  family without a VPN)

### 7. Settings (`#/settings`)
Configure household branding, your Homestead workspace folder (`~/homestead`),
automatic daily encrypted deduplicated backups, your emergency recovery key,
and review the security & access logs.

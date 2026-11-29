# Using Your Homestead

This guide covers day-to-day life with your Homestead: dropping items into the
Universal Inbox, browsing your Data & Mesh, connecting AI assistants over MCP,
inviting family & guests, and keeping encrypted backups.

## Home Screen & Universal Household Inbox

Your Home Screen (`#/`) is your family's daily launcher:

- **Universal Inbox bar:** Drag in a PDF bill, photo of a receipt, recipe
  screenshot, or type *"add oat milk, eggs, and cilantro"* (or `#grocery-list`
  to direct manually). Homestead stores the file as a content-addressed blob,
  routes it to the matching app automatically (with **1-click Undo**), and fires
  any downstream Bridges (like **Documents → HSA Receipts**).
- **Local Watched Folder:** Under **Settings → Universal Inbox**, point
  Homestead at any local folder (such as an iCloud Drive folder). Files dropped
  there are ingested automatically and moved into `Processed/`.
- **iOS Share Sheet / Apple Shortcut:** Send any PDF, photo, or URL from iPhone
  straight to `POST /v1/inbox?source=shortcut`.
- **Global Search (`⌘K`):** Press `⌘K` anywhere in the admin console to search
  across every household collection using SQLite FTS5, or jump to any app.

## Data & Mesh

Open **Data & Mesh** (`#/data`) to see the heart of your Homestead:

- **Mesh Overview:** A live view of every household collection, its schema
  version and active bidirectional lenses, which apps read/write it, active
  Bridges & Inbox handlers, and which AI assistants have access.
- **Portability:** Export your entire household database as JSON in 1 click at
  any time. Your data outlives any UI.

## Apps & Starter Packs

Open **Apps** (`#/apps`) to browse starter packs and the community registry:

- **Paperwork Autopilot:** `Documents` + `Receipts` — drop medical bills or
  charitable letters once; local AI classifies them and mirrors them into tax
  and HSA tracking automatically.
- **Kitchen & Groceries:** `Recipes` + `Grocery List` — save recipes from text
  or photos, push ingredients straight to the shared grocery list, and check off
  items live together at the store.
- Every app runs on an isolated zero-network origin, declares plain-language
  permissions, supports a per-app **Local AI only** lock, and can be reversed
  with **1-click Undo**.

## AI & Agents

Open **AI & Agents** (`#/ai`) to connect your existing AI subscriptions and
configure local-first in-app AI:

- **Assistants (MCP):** Connect Claude Desktop, Claude Code, ChatGPT, Gemini, or
  Cursor over OAuth 2.1. Grant persistent per-collection **Read**, **Direct
  Write**, or **Propose Only** permissions — plus optional `read_blob` and
  sandboxed **App Builder** tools. Adjust or revoke permissions inline anytime.
- **Personal Backend Kit:** Click **Copy Backend Prompt** to hand your live
  collections, bindings, and SDK contract to Claude Code, Cursor, Codex, or
  Lovable, or run `homestead new my-app --template react`.
- **In-App AI (`homestead.ai`):** Auto-detects local **Ollama** or **LM Studio**
  (free, private, zero API key) or accepts a single optional cloud API key
  (Anthropic, OpenAI, or Gemini).
- **Requests:** Queue an app build, remix, or schema-mesh request and copy a
  ready-made prompt straight into your connected assistant.

## Remote Access (Wi-Fi, Tailscale, or Cloudflare Tunnel)

Open **Remote Access** (`#/front-door`) to choose how your household connects:

- **At Home Only:** Zero internet exposure; phones sign in on home Wi-Fi via QR
  code or 6-digit pairing.
- **Tailscale (1-click):** End-to-end encrypted private mesh for your own
  devices with zero third-party TLS termination.
- **Cloudflare Tunnel (Free Front Door):** Free public HTTPS on your own domain
  with zero server to rent or maintain — paste a scoped Cloudflare API token,
  pick your domain from the dropdown, and Homestead sets up the tunnel and DNS
  records automatically. Unlocks family phone access without VPNs, guest invite
  links, and cloud AI (`claude.ai`, `chatgpt.com`).

## People, Sharing, Proposals & Backups

- **People & Sharing (`#/people`):** Manage Admins, Family members, passkeys,
  device revocations, and scoped Guest invite links (**Surfaces**).
- **Proposals (`#/proposals`):** Every app install, schema evolution lens,
  Steward duplicate merge, and gated agent change arrives as a plain-language
  Proposal with **1-click Undo**.
- **Settings (`#/settings`):** Configure your local Watched Inbox Folder,
  automatic daily encrypted backups + emergency recovery key, and review the
  security & access log.

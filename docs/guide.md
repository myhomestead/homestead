# Using Your Homestead

This guide covers day-to-day life with your Homestead: dropping items into the
Universal Inbox, setting up recurring Sources, browsing Data & Mesh, connecting
AI assistants over MCP, inviting family & guests, and keeping encrypted backups.

## Home Screen & Universal Household Inbox

Your Home Screen (`#/`) is your family's daily launcher:

- **Universal Inbox bar:** Drag in a one-off PDF bill, photo of a receipt,
  recipe screenshot, or type *"add oat milk, eggs, and cilantro"*. Homestead
  stores the file as a content-addressed blob, routes it to the matching app
  automatically (with **1-click Undo**), and fires downstream bridges (like
  **Documents → HSA Receipts**).
- **Local Watched Folder:** Under **Settings → Universal Inbox**, point
  Homestead at a dedicated folder (for example, `~/Documents/Homestead Inbox`
  or an iCloud Drive subfolder). Files dropped there are ingested automatically
  and moved into `Processed/`.
- **API / Apple Shortcut drop:** Authenticated household members can POST a
  PDF, photo, or note straight to `POST /v1/inbox?source=shortcut` using a
  member bearer token (or use a Quick Drop webhook under **Sources**).
- **Global Search (`⌘K`):** Press `⌘K` anywhere in the admin console to search
  across every household collection using SQLite FTS5, or jump to any app.

## Universal Inbox vs. Sources (`#/sources`)

Homestead offers two complementary ways to bring files and messages in:

- **Use the Universal Inbox** (on your Home Screen) for **ad-hoc drops**—a PDF
  you just downloaded, a quick grocery note, or a receipt photo you want routed
  to whichever app fits best.
- **Use Sources (`#/sources`)** for **recurring, automated pipelines** wired to
  a specific destination app:
  - **Gmail:** Periodically imports emails and PDF attachments matching a Gmail
    label or search query (e.g., `label:Homestead`) straight into **Documents**.
  - **Watched Folder (`folder-watcher`):** Watches a scanner or cloud folder
    with subfolder-to-tag rules and configurable archive behavior.
  - **Quick Drop (`quick-drop`):** Provides a dedicated webhook URL for
    automations and shortcuts.

See [Ingestion Sources & Pipelines](ingestion.md) for full details.

## Data & Mesh

Open **Data & Mesh** (`#/data`) to see the heart of your Homestead:

- **Mesh Overview:** A live view of every household collection, its schema
  version and active lenses, which apps read/write it, active bridges & inbox
  handlers, and which AI assistants have access.
- **Portability:** Export your entire household database as JSON in 1 click at
  any time. Your data outlives any UI.

## Apps & Starter Packs

Open **Apps** (`#/apps`) to browse starter packs and the community registry:

- **Paperwork Autopilot:** `Documents` + `Receipts` — drop medical bills or
  charitable letters once; local AI classifies them and mirrors them into tax
  and HSA tracking automatically.
- **Kitchen & Groceries:** `Recipes` + `Grocery List` — save recipes from text
  or photos, push scaled ingredients straight to the shared grocery list, and
  check off items live together at the store.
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

## Remote Access (Wi-Fi, Cloudflare Tunnel, or Tailscale)

Open **Remote access** (`#/front-door`) to choose how your household connects:

- **At Home Only:** Zero internet exposure; phones sign in on home Wi-Fi via QR
  code or 6-digit pairing.
- **Cloudflare Tunnel (Free Front Door):** Free public HTTPS on your own domain
  with zero server to rent or maintain — install `cloudflared`, paste a scoped
  Cloudflare API token, pick your domain from the dropdown, and Homestead sets
  up the tunnel and per-app DNS records automatically. Unlocks family phone
  access without VPNs, guest invite links, passkeys on phones, and cloud AI
  (`claude.ai`, `chatgpt.com`).
- **Tailscale (Beta):** End-to-end encrypted private mesh for your own devices
  with zero third-party TLS termination (currently best for the Home Screen and
  admin console; isolated per-app subdomains require Home Wi-Fi or Cloudflare
  Tunnel).

## People, Sharing, Proposals & Backups

- **People and sharing (`#/people`):** Manage Admins, Family members, passkeys,
  device revocations, and scoped Guest invite links (**Surfaces**).
- **Proposals (`#/proposals`):** Every app install, schema evolution lens,
  Steward duplicate merge, and gated agent change arrives as a plain-language
  Proposal with **1-click Undo**.
- **Settings (`#/settings`):** Configure your local Watched Inbox Folder,
  automatic daily encrypted backups + emergency recovery key, and review the
  security & access log.

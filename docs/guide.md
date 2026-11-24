# Using Your Homestead

This guide covers day-to-day life with your Homestead: installing and building
apps, inviting family and guests, connecting AI assistants, and keeping your
data safe.

## Your Home screen & apps

Your Home screen is your family's launcher. From here you can:

- Open any installed app in one tap.
- Browse your household's data collections under **Your data** (each app
  defines the collections it needs—nothing is bloated or locked in).
- Press `⌘K` (or tap **Quick jump**) to jump directly to any app, collection,
  or setting.
- Add your Homestead to your phone's home screen (**Share → Add to Home
  Screen** on iOS, or **Install** in Chrome) so it opens like a native app.

### Installing apps from the catalog

Open **Apps** in the sidebar to browse starter apps and the community registry.
Before anything is installed, Homestead shows you in plain language:

- Which data collections the app creates or reads.
- Whether the app asks to use AI or send notifications.

If an app ever does something you don't like, every app install and change can
be reversed with **1-click Undo** from the app's page or **Proposals**.

## Building custom apps with AI

Homestead is designed so your family can have small, personal apps tailored to
your household—without writing code by hand.

### App Studio

Open **App Studio** in the sidebar to describe a new app, tweak an existing
one, remix a starter app, or connect two apps together. App Studio builds and
tests changes inside an isolated **sandbox** with sample data so you can
preview the app as an Admin, Family member, or Guest before clicking **Ship
it** to propose the install.

### Connecting AI models & assistants

Open **Settings → AI & Assistants** to set up AI in whichever way fits your
household:

- **Sign in with ChatGPT:** Connect your existing ChatGPT Plus/Pro account—no
  API key required.
- **Local models (private, free):** If **Ollama** or **LM Studio** is running
  on your computer, Homestead detects it automatically. You can even lock
  in-app AI to **Local only** so household data never leaves your computer.
- **Cloud API keys:** Add OpenAI, Anthropic (Claude), or Google (Gemini) keys
  and map them to **Fast**, **Smart**, and **Vision** tiers.
- **External AI assistants (MCP):** Connect Claude Desktop, Claude Code,
  ChatGPT, Gemini, Codex, or Cursor so your assistant can build and propose
  apps directly. (Note: cloud web assistants like `claude.ai` or `chatgpt.com`
  need a **front door** address since they cannot reach `localhost`.)

For more on how apps use AI safely with quotas and privacy locks, see
[Homestead-Brokered App AI Service](app-ai-service.md).

## People, roles, and sharing

Open **People and sharing** in the sidebar to manage who has access to your
Homestead. There are three roles:

- **Admin:** Runs your Homestead—can install apps, approve proposals, manage
  backups, configure remote access, and invite or revoke people.
- **Family member:** Lives in the household—sees and uses your Homestead's
  apps, can propose new apps or changes for an admin to approve, and can
  connect phone apps.
- **Guest:** Sees *only* the specific pages or shares sent to them (for
  example, a shared trip itinerary or photo album).

### Invites & passkeys

To bring someone in, create an **invite** on their profile and either let them
scan the QR code in person or text them the invite link. When they tap
**Open**, they're signed in without a password. Once signed in over HTTPS, they
can tap **Add a passkey** so Face ID, Touch ID, or their device passkey signs
them in automatically next time.

If someone loses a phone or you want to remove access, open their profile in
**People and sharing** to remove a single device or revoke all access
instantly.

## Proposals, the Steward, and Messages to send

- **Proposals:** Whenever an AI assistant, family member, or the Steward
  suggests a new app, an upgrade, or a schema change, it lands in
  **Proposals**. Nothing takes effect until an admin reviews the plain-language
  summary and clicks **Approve**.
- **The Steward:** Your Homestead's built-in caretaker. It watches for
  overlapping data between apps (for example, two apps tracking similar items)
  and proposes clean ways to connect them—never making changes on its own. See
  [The steward](steward.md).
- **Messages to send (Outbox):** When an app wants to notify someone (like
  reminding a family member about a bill or chore), it queues a message here
  unless you've configured email delivery in **Settings**.

## Backups & moving to a new computer

Open **Settings → Backups** to:

- Pick a cloud-synced folder (iCloud Drive, Dropbox, Google Drive, OneDrive) or
  an external drive for daily encrypted backups.
- Click **Back up now** or **Test latest backup** to verify your backup can be
  decrypted with your recovery key.
- Download a portable encrypted backup file at any time.

To move your Homestead to a new computer, install Homestead on the new machine
and choose **Restore from a backup** on the first-run screen using your backup
file and emergency recovery key. See [Backups, recovery and moving](backups.md)
for full details.

# Task 17: Delightful Setup Wizard Polish (Personalization, Live Preview, Cross-Device Celebration & App Wishlist)

Status: Pending
Depends on: [Task 12](./12-zero-api-key-agent-onboarding.md), [Task 13](./13-guided-setup-wizard-and-cloud-backups.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md)

## Goal
Elevate the 4-step Guided Welcome Wizard from Task 13 into a warm, interactive, family-friendly onboarding experience by adding four high-delight features:
1. **Make It Yours (Personalization + Reordered Emotional Arc):** Let families pick a home emblem and accessible accent color right at the start—applying it across the console, Home Launcher, invite cards, and dynamic PWA `/icon.svg` + `/manifest.webmanifest`—and put the rewarding steps ("Make it yours" + "Pick your first apps") before the "Safety Net" (Recovery Key + Off-site Backup) step.
2. **Live Home Launcher Mini-Preview:** Render a real-time miniature preview of the family's Home Launcher alongside the wizard that updates immediately as the Homestead name, emblem, accent color, installed apps, and invited family members change.
3. **Cross-Device "Connected!" Celebration:** While showing the Home Wi-Fi QR code or a family member's invite QR code in the wizard, detect in real time when a phone connects or an invite is claimed and animate the card into a celebratory green state (*"Your phone is connected!"* / *"<Name> just joined <Homestead>!"*).
4. **"Wish for an App" Box:** Add a plain-English app wishlist input directly inside the wizard's app-picking step (and in `#/apps`) that queues a `build_app` entry in Task 12's `agent_tasks` queue with a 1-click prompt for the family's connected AI assistant.

## Why
Opening setup with emergency recovery warnings feels like configuring a NAS or crypto wallet rather than moving into a family home. Letting families personalize their space, watch their Home Launcher come to life, see a live celebration when their phone connects, and immediately wish for custom apps creates an unforgettable first 2 minutes while still guiding them cleanly through off-site backups and recovery safety.

## Changes Required

### 1. Homestead Personalization Storage & Dynamic PWA Branding (`crates/core/src/`, `crates/hub/src/lib.rs`)
- **Profile settings (`emblem` & `accent_color`):**
  - Store optional `emblem` (validated against a curated safe set of home emblems/emoji or short identifier, e.g. `🏡`, `🌲`, `☀️`, `🐝`, `🌊`, `🏔️`, `🌻`, `🦉`; default `🏡`) and `accent_color` (validated hex from a curated WCAG-accessible palette, e.g. forest `#2f6f4e`, terracotta `#b85437`, ocean `#25638f`, plum `#6d458a`, amber `#a6631b`, slate `#3f556b`; default `#2f6f4e`) on Homestead settings via `Store` (so changes are audited and backed up).
  - Expose `emblem` and `accent_color` on `GET /v1/homestead` (public/authenticated metadata used by Home Launcher, invite page, and console).
  - Allow admins to update `display_name`, `emblem`, and `accent_color` via `PATCH /v1/homestead` (or existing Homestead profile/settings endpoint, following AEP `snake_case`).
- **Dynamic PWA icon & manifest (`crates/hub/src/lib.rs`):**
  - Update `GET /icon.svg` to tint the Homestead SVG icon using the configured `accent_color` (safely validated hex only—never raw untrusted strings interpolated into SVG!).
  - Update `GET /manifest.webmanifest` to reflect the configured `theme_color` (`accent_color`) and `name` (`display_name`).
- **Real-time connection / invite-claim status for the wizard (`crates/hub/src/lib.rs`):**
  - Ensure an authenticated admin in the wizard can detect new device sessions and newly claimed invites cleanly—either via an existing SSE stream or a lightweight admin endpoint `GET /v1/homestead/onboarding-events` (or `GET /v1/sessions` + `GET /v1/invites` returning `session_count`, `recent_sessions`, and invite `claimed_by`/`claim_time` timestamps) so the wizard recognizes within ~2 seconds when a second device signs in or an invited family member joins.

### 2. Reordered Wizard, Personalization, Live Preview & Celebrations (`crates/hub/console/app.js`, `crates/hub/console/style.css`)
- **Theme application globally:**
  - Apply `--accent` (and derived hover/tint CSS variables) on `document.documentElement` whenever `state.homestead.accent_color` loads or changes, styling buttons, active links, Home Launcher header, and invite acceptance cards consistently.
  - Display the Homestead's `emblem` cleanly beside `display_name` in the Home Launcher header and invite screen.
- **Reordered 4-Step Welcome Wizard (all steps skippable, progress persisted in `localStorage`):**
  - **Step 1 — Make It Yours:** Edit Homestead name, pick an emblem from curated pills, pick an accessible accent color swatch (`PATCH /v1/homestead`), with live visual feedback across the entire page and mini-preview.
  - **Step 2 — Pick Your First Apps (+ "Wish for an App"):**
    - Registry app grid with 1-click **Install** buttons (from Task 13).
    - Right underneath: **"Wish for an app"** card with a single-line input (*"Missing something? Describe an app you wish you had, like 'Track our dog's meds'"*) and **"Save wish"** button calling `POST /v1/agent-tasks` (`kind: "build_app"`).
    - After submitting, displays a warm confirmation badge (*"Added to your AI assistant's wishlist"*) plus a 1-click **"Copy prompt for your AI assistant"** button.
    - Also surface the same compact **"Wish for an app"** box on `#/apps` so families can request custom apps anytime after onboarding.
  - **Step 3 — Connect Phones & Invite Family (with Live Celebration):**
    - Shows the admin's Home Wi-Fi QR code (and optional Tailscale / `homestead-relay://` link) plus the inline **"Add a family member"** form with instant QR code + 1-click **"Copy friendly text message"**.
    - While on Step 3, watches for newly connected sessions (compared against baseline session IDs when Step 3 opened) and newly claimed invites (every 2s while visible, cleaned up immediately on route/step leave).
    - When a new phone connects or an invite is claimed, transitions the corresponding card into a celebratory green state (*"Your phone is connected!"* or *"{name} just joined {homestead}!"*) with a subtle CSS celebration animation gated behind `@media (prefers-reduced-motion: no-preference)`.
  - **Step 4 — Safety Net (Off-Site Backups & Emergency Recovery Key):**
    - Combines Task 13's auto-detected 1-click cloud backup folders (iCloud Drive / Dropbox / Google Drive / OneDrive) + **"Test latest backup"** verification with the printable Emergency Recovery Key sheet in one calm, reassuring final step before landing on the Home Launcher.
- **Live Home Launcher Mini-Preview (desktop/tablet two-column layout, collapsible/compact on narrow screens):**
  - Persistent side card inside the Welcome Wizard rendering a crisp miniature preview of the family's Home Launcher:
    - Header bar tinted with live `accent_color`, showing `emblem` + `display_name`.
    - Live grid of installed app tiles (animating in as apps are installed on Step 2, plus a soft dashed tile for any submitted app wish!).
    - Live family member pill/avatar row updating as family members are added on Step 3 (with a green dot when a member joins live!).
- **Settings integration (`#/settings`):**
  - Add a compact **Appearance** row (emblem + accent color picker) so admins can update their Homestead's look anytime after setup.

## Acceptance Criteria
- `PATCH /v1/homestead` validates and persists `emblem` and `accent_color`, rejecting arbitrary/invalid colors or unsafe strings (preventing SVG/CSS injection).
- `GET /icon.svg` and `GET /manifest.webmanifest` reflect the saved `accent_color` and `display_name`.
- Submitting a wish in the wizard's **"Wish for an app"** box creates a `kind: "build_app"` task in `agent_tasks` (`GET /v1/agent-tasks`) with zero errors.
- Wizard Step 3 detects a newly created session or claimed invite and transitions the QR card to the celebratory connected state (and stops polling/listening when navigating away).
- Live Home Launcher mini-preview accurately reflects live changes to name, emblem, accent color, installed apps, wishes, and invited members.
- All user-facing copy uses **"your Homestead," "invite," and "front door"** (never "hub"), and animations respect `prefers-reduced-motion`.

## Tests
- Core/hub unit & integration tests in `crates/hub/tests/api.rs`:
  - `PATCH /v1/homestead` updates `emblem` and `accent_color`, rejects invalid hex / injection payloads (`400`), and persists across reload.
  - `GET /icon.svg` and `GET /manifest.webmanifest` return updated `accent_color` and `display_name`.
  - App wish submission via `POST /v1/agent-tasks` (`kind: "build_app"`) round-trips cleanly.
  - Onboarding connection/invite-claim status reflects newly added sessions and claimed invites.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `node --check crates/hub/console/app.js`.

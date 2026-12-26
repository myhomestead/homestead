# Homestead for Slack

Receive real-time Slack notifications whenever an AI agent or app creates a Homestead proposal, and click **Approve**, **Reject**, or **Reject with reason…** right from Slack.

- **Socket Mode** — connects outbound to Slack and Homestead, so it works with a local Mac or private self-hosted Homestead with **no public webhook URL or tunnel** required.
- **Least privilege & agent-safe** — uses a non-agent app token scoped strictly to `proposals:read,proposals:decide`. Homestead enforces that AI agents can never receive `proposals:decide`, apps can never self-approve, and private `users/*` proposals stay hidden.
- **Bi-directional sync** — listens to `GET /v1/changes:stream?collections=proposals`, so if a proposal is approved or rejected in the Console UI, Mac App, or CLI, the Slack card updates automatically and removes its action buttons.

---

## 1. Create a least-privilege Homestead token

Choose either the Console UI or CLI to create a **non-agent (`app`)** token with **only** `proposals:read` and `proposals:decide`:

### Option A — Console UI (easiest with the Mac App)
1. Open the Homestead Data UI and go to **Tokens** (`#/tokens`).
2. Click **New Scoped API Token**.
3. Enter a display name (e.g. `Slack Proposals Bot`) and leave **Client kind** set to **App** (`actor.is_agent = false`).
4. Set all **Collection permissions** to **No access**.
5. Under **Platform services**, check **`proposals:read`** and **`proposals:decide`**.
6. Click **Create & issue token** and copy the `hsa_...` token.

### Option B — CLI
```sh
homestead login --hub http://localhost:8787 --email <you@example.com> --password <password>
homestead token create slack-bot \
  --name "Slack Proposals Bot" \
  --kind app \
  --scopes proposals:read,proposals:decide
```

Copy the printed `hsa_...` token. (This token can only read and decide shared/household/schema proposals—it cannot read collections, edit schemas directly, or access backups.)

---

## 2. Create and install the Slack App

1. Open [api.slack.com/apps](https://api.slack.com/apps) → **Create New App** → **From a manifest**.
2. Select your workspace and paste the contents of [`manifest.yaml`](./manifest.yaml).
3. Go to **Basic Information → App-Level Tokens** → **Generate Token and Scopes**:
   - Name: `socket-mode`
   - Scope: `connections:write`
   - Copy the `xapp-...` token (`SLACK_APP_TOKEN`).
4. Go to **Install App** → **Install to Workspace** and copy the **Bot User OAuth Token** (`xoxb-...`, `SLACK_BOT_TOKEN`).
5. Invite the bot to your approvals channel by typing `/invite @Homestead` in Slack.
6. Copy the **Channel ID** (`C...`): right-click the channel → **View channel details** → copy the ID at the bottom (`SLACK_CHANNEL_ID`).
7. *(Recommended for shared channels)* Copy your **Slack Member ID** (`U...`): click your profile photo → **Profile** → **⋮ (More)** → **Copy member ID**, and set `SLACK_ALLOWED_APPROVERS`.

---

## 3. Configure and start

```sh
cd integrations/slack
npm install
cp .env.example .env
# Edit .env with HOMESTEAD_URL, HOMESTEAD_TOKEN, SLACK_BOT_TOKEN, SLACK_APP_TOKEN, SLACK_CHANNEL_ID
npm start
```

`npm start` automatically loads `.env` from the current directory (or `integrations/slack/.env`) without overriding exported environment variables.

You should see:

```text
[homestead-slack] Socket Mode bot running -> channel=C... homestead=http://localhost:8787
[homestead-slack] connected to proposal stream (cursor=...)
```

---

## 4. Verify it works

1. In Slack, run `/homestead-proposals` — the bot should reply privately with any pending proposals (or *"No pending Homestead proposals right now."*).
2. Trigger a gated write from an agent (or create a test proposal via `POST /v1/proposals`). A Block Kit card with **Approve**, **Reject**, and **Reject with reason…** buttons will appear in your configured channel immediately.
3. Click **Approve** or **Reject** — the card updates in place with the decision and your Slack `@username`, and `homestead proposal list` reflects the resolved status.

---

## Environment Variables

| Variable | Required | Description |
| --- | --- | --- |
| `HOMESTEAD_URL` | Yes | Base URL of your Homestead server (e.g. `http://localhost:8787`) |
| `HOMESTEAD_TOKEN` | Yes | Non-agent app token with `proposals:read,proposals:decide` |
| `HOMESTEAD_CONSOLE_URL` | No | URL used for "Review in Console" links (defaults to `HOMESTEAD_URL`) |
| `SLACK_BOT_TOKEN` | Yes | Slack Bot User OAuth Token (`xoxb-...`) |
| `SLACK_APP_TOKEN` | Yes | Slack App-Level Token (`xapp-...`) with `connections:write` |
| `SLACK_CHANNEL_ID` | Yes | Channel ID (`C...`) where proposal cards are posted |
| `SLACK_ALLOWED_APPROVERS` | No | Comma-separated Slack Member IDs (e.g. `U0123ABC,U0456DEF`) allowed to click Approve/Reject. Recommended for shared channels. |
| `POST_EXISTING_PENDING` | No | Set to `true` to post already-pending proposals on startup (default `false`) |

---

## Running in the Background

- **tmux / screen:** `tmux new -d -s homestead-slack 'cd /path/to/homestead/integrations/slack && npm start'`
- **macOS (`launchd`) / Linux (`systemd`):** Point the service `WorkingDirectory` to `integrations/slack` and run `node src/index.mjs` (or pass environment variables directly in the service definition).

---

## Troubleshooting

- **`not_in_channel` when posting:** Run `/invite @Homestead` in the target Slack channel.
- **`403` when clicking Approve/Reject:** Ensure the Homestead token was created with **Client kind = App** (`--kind app`), not `agent`, and includes both `proposals:read` and `proposals:decide`.
- **`404` on `/v1/changes:stream?collections=proposals`:** Rebuild/restart your `homestead` server binary so it includes `proposals` SSE stream support.
- **Unauthorized click message in Slack:** Add your Slack Member ID (`U...`) to `SLACK_ALLOWED_APPROVERS` in `.env` and restart the bot.

## Tests

```sh
npm --prefix integrations/slack test
```

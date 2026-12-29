# Troubleshooting & FAQ

Answers to the most common questions and setup snags when running Homestead.

---

## Server, Ports & Data Storage

### "Address already in use" / Something else is using port 8787

Another process (or another copy of `homestead`) is already bound to port `8787`. Stop the other process, or choose a different port:

```sh
homestead serve --port 8788
# or bind to all interfaces for LAN access:
homestead serve --listen 0.0.0.0:8788
```

### Where does Homestead store my database and files?

- **`homestead serve`:** Defaults to `~/homestead/data/` (`homestead.db`, uploaded blobs in `homestead.db.files/`, and local backups in `homestead.db.backups/`). Override with `--dir`, `--db`, or `HOMESTEAD_DIR`.
- **`homestead dev`:** Defaults to `./.homestead/data/` inside your current project directory so each repo stays isolated (add `.homestead/` to `.gitignore`).

### I started Homestead with `--public-dir` (or a Blueprint) — where did the Admin Console go?

Whenever your frontend owns `/`, Homestead automatically moves the Admin Console to **`/_/`** (for example, `http://localhost:8787/_/`). Operator sessions (`hs_admin`) and hosted app sessions (`hs_session`) use completely separate cookies, so you can stay signed into `/_/` while testing `/` as a signed-out visitor or regular end-user.

---

## Remote Access, HTTPS & Passkeys

### Devices on my LAN can't reach Homestead

By default, `homestead serve` binds to `127.0.0.1:8787` (loopback only) for safety. To accept connections from other devices on your local network, pass `--listen 0.0.0.0:8787` and allow TCP port `8787` through your firewall.

### Passkeys say "Passkeys need HTTPS" or fail to register

Browsers only permit WebAuthn passkeys on `http://localhost` or an **HTTPS** origin—not on plain `http://192.168.x.x:8787`.

- Put Homestead behind an HTTPS reverse proxy or tunnel (Caddy, nginx, Tailscale, or Cloudflare Tunnel) and start it with `--origin https://your-domain`.
- Open your `https://your-domain` address before enrolling passkeys, since passkeys are bound to that exact origin.

---

## Sign-In, Users & Lockouts

### A user is locked out or lost their device

In the Admin Console, open **Users & Auth** (`#/users`), select the user, click **Revoke sessions** (immediately disconnecting active cookies, SSE streams, and MCP sessions), and either reset their password or generate a one-time reset token.

### I'm the operator and lost every device / forgot my password

- **With terminal access to the machine:** Run `homestead superuser upsert --email admin@example.com --password 'new-strong-password'` against the server's `--dir` / `--db`.
- **With your emergency recovery key:** Use **Use your recovery key** on the sign-in screen (or `POST /v1/sessions:recover`) and immediately reset your credentials or register a new passkey.

### I forgot to save my emergency recovery key during setup

If you can still sign in as a superuser, open **Settings → Backups** (`#/settings`), generate a new recovery key, save it safely, and click **Back up now** so your newest snapshot is encrypted with the new key. *(Older snapshots still require the previous key.)*

---

## AI Agents, MCP & Proposals

### Why did an agent write return `202 Accepted` instead of `200 OK`?

A tri-state rule (`require_proposal`), a `<collection>:propose` scope, a `before_*` hook, or the global `propose_only` guardrail routed the write to the **Review Inbox** (`#/inbox`) for human approval.

- Check why with `homestead explain --verb update --resource <collection>/<id> --actor apps/<agent-id>`.
- New collections default to `delete.require_proposal = "actor.is_agent"`, so agents always need approval before deleting records unless you explicitly change that rule.

### Why is an agent getting `503 Service Unavailable` or `403 Forbidden`?

1. **Check the emergency kill switch:** Run `homestead guardrails get` (or check **Agent Activity** at `#/activity`). `paused` returns `503` for all agent calls; `read_only` returns `403` for all agent writes.
2. **Check scopes and policies:** Run `homestead explain` or call the `explain_policy` MCP tool to see the exact rule, grant, or scope that blocked the call.
3. **Remember `actor.is_agent`:** Agent tokens can never approve/reject proposals, manage hooks/workers/schedules, or change auth settings.

### Cloud web assistants (`claude.ai`, `chatgpt.com`) can't reach `/mcp`

Cloud assistants run on remote servers and cannot reach `http://localhost:8787/mcp`. Put Homestead behind an HTTPS reverse proxy or tunnel (Caddy, nginx, Tailscale Funnel, or Cloudflare Tunnel) and start it with `--origin https://your-domain` so OAuth 2.1 discovery advertises `https://your-domain/mcp`. Local desktop clients (Claude Code, Claude Desktop, Cursor) can connect directly to `http://localhost:8787/mcp`.

### Brokered AI (`hs.ai`), AI hooks, or `/v1/ai/openai/v1` aren't responding

Open **Integrations** (`#/integrations`) in the Console:
- Confirm at least one provider is configured and running (local **Ollama** / **LM Studio**, or a cloud API key) and click **Test**.
- Verify the caller's token includes `ai:use` (plus `ai:vision` and `blobs:read` when passing blob files).
- If **Local AI only** (`local_only`) is enabled on that app, cloud tiers are intentionally blocked until you run a local model or disable `local_only`.

### My Pull Worker isn't receiving invocations (or sync hooks fail with `503`)

- Confirm the worker process is running and authenticated with its `hbw_` token (`homestead worker list` shows online status and `last_heartbeat_time`).
- For `fail_closed` synchronous `before_*` hooks, Homestead fails fast with `503` whenever no worker is online rather than hanging until timeout.
- Inspect failed or `dead_letter` jobs with `homestead invocation list --status dead_letter` and replay them with `homestead invocation replay <id>`.

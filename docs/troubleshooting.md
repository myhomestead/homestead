# Troubleshooting & FAQ

Quick fixes for the most common setup, networking, auth, agent, and worker issues.

---

## Server, Ports & Storage

### "Address already in use" on port `8787`

Another process (or another Homestead instance) is already bound to `8787`. Stop it, or pick another port:

```sh
homestead serve --port 8788
# Or bind all interfaces for LAN access:
homestead serve --listen 0.0.0.0:8788
```

### Where are my SQLite database and uploaded files stored?

- **`homestead serve`:** `~/homestead/data/` (`homestead.db`, `homestead.db.files/`, `homestead.db.backups/`). Override with `--dir`, `--db`, or `HOMESTEAD_DIR`.
- **`homestead dev`:** `./.homestead/data/` inside your current project directory so each repo stays isolated (keep `.homestead/` in `.gitignore`).

### I passed `--public-dir` (or `site.mount: root`) — where did the Admin Console go?

Whenever your frontend owns `/`, Homestead moves the Admin Console to **`/_/`** (e.g. `http://localhost:8787/_/`). Operator sessions (`hs_admin`) and hosted app sessions (`hs_session`) use separate cookies, so you can stay signed into `/_/` while testing `/` as a signed-out visitor or end-user.

---

## Remote Access, HTTPS & Passkeys

### Devices on my LAN can't reach Homestead

By default, `homestead serve` binds to `127.0.0.1:8787` (loopback only) for safety. Pass `--listen 0.0.0.0:8787` and open TCP `8787` in your local firewall.

### Passkeys fail or say "Passkeys need HTTPS"

Browsers only allow WebAuthn passkeys on `http://localhost` or an **HTTPS** origin—not on `http://192.168.x.x:8787`. Put Homestead behind Caddy, nginx, Tailscale, or Cloudflare Tunnel and pass `--origin https://your-domain`. See [Going to Production](production.md).

### SSE streams (`watch()`, `/mcp`, `hs.ai.stream()`) stall behind nginx

Your reverse proxy is buffering responses. Add `proxy_buffering off; proxy_cache off; proxy_read_timeout 3600s;` in nginx (or `flush_interval -1` in Caddy). See [Going to Production](production.md#2-https-reverse-proxies--tunnels).

---

## Sign-In, Users & Recovery

### A user is locked out or lost their device

Open **Users & Auth** (`#/users`) in the Console, select the user, click **Revoke sessions** (immediately disconnecting active cookies, SSE streams, and MCP sessions), and either set a new password or generate a one-time reset token.

### I'm the operator and locked myself out

- **With shell access to the server:** Run `homestead superuser upsert --email admin@example.com --password 'new-strong-password'` pointing at your `--dir` / `--db`.
- **With your emergency recovery key:** Click **Use your recovery key** on the sign-in screen (or call `POST /v1/sessions:recover`) and immediately reset your password or enroll a new passkey.

### I forgot to save my emergency recovery key during setup

If you can still sign in as a superuser, open **Settings → Backups** (`#/settings`), generate a new recovery key, store it safely, and click **Back up now** so your latest snapshot is encrypted with the new key. *(Older snapshots still require the previous key.)*

---

## AI Agents, MCP & Guardrails

### Why did an agent write return `202 Accepted` instead of `200 OK`?

A tri-state rule (`require_proposal`), a `<collection>:propose` scope, a `before_*` hook, or the global `propose_only` kill switch routed the write to the **Review Inbox** (`#/inbox`).

- Inspect the exact rule with `homestead explain --verb update --resource <collection>/<id> --actor apps/<agent-id>`.
- New collections default to `delete.require_proposal = "actor.is_agent"`, so agents always require approval before deleting unless you explicitly change that rule.

### Why is an agent receiving `503`, `429`, or `403`?

1. **Check the kill switch:** Run `homestead guardrails get` (or check **Agent Activity** at `#/activity`). `paused` returns `503` for all agent calls; `read_only` returns `403` for all writes.
2. **Check per-agent velocity limits:** `429` means the agent hit `max_writes_per_hour` or `max_deletes_per_day` with `on_limit: deny`.
3. **Simulate the policy:** Run `homestead explain` (or MCP `explain_policy`) to trace scopes, grants, and CEL rules.
4. **Remember `actor.is_agent`:** Agent principals are unconditionally blocked (`403`) from approving proposals, editing hooks/workers/schedules, or changing auth settings.

### Cloud assistants (`claude.ai`, `chatgpt.com`) can't reach `/mcp`

Cloud assistants run on remote servers and cannot reach `http://localhost:8787/mcp`. Expose Homestead over HTTPS (Caddy, nginx, Tailscale Funnel, or Cloudflare Tunnel) and start it with `--origin https://your-domain` so OAuth 2.1 discovery advertises `https://your-domain/mcp`.

---

## Brokered AI & Pull Workers

### `hs.ai`, AI hooks, or `/v1/ai/openai/v1` aren't responding

Open **Integrations** (`#/integrations`) in the Console:
- Confirm at least one provider (local **Ollama** / **LM Studio**, or a cloud API key) is configured and passes **Test**.
- Verify the caller's token includes `ai:use` (plus `ai:vision` and `blobs:read` when passing blob paths).
- If `local_only` is enabled on that app, cloud tiers are intentionally blocked until you configure a local model or disable `local_only`.

### My Pull Worker isn't receiving invocations (or sync hooks fail with `503`)

- Confirm the worker process is running with its `hbw_` token (`homestead worker list` shows online status and `last_heartbeat_time`).
- For `fail_closed` synchronous `before_*` hooks, Homestead fails fast with `503` when no worker is online rather than hanging until `timeout_ms`.
- Check failed jobs with `homestead invocation list --status dead_letter` and replay them with `homestead invocation replay <id>`.

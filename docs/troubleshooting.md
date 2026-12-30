# Troubleshooting and FAQ

Fixes for common setup, networking, auth, agent, and Pull Worker problems.

---

## Server, ports, and storage

### "Address already in use" on port `8787`

Another process or Homestead instance is bound to `8787`. Stop it, or pick another port:

```sh
homestead serve --port 8788
# Or bind all interfaces for LAN access:
homestead serve --listen 0.0.0.0:8788
```

### Where are my SQLite database and uploaded files stored?

- **`homestead serve`.** Stores `homestead.db`, `homestead.db.files/`, and `homestead.db.backups/` under `~/homestead/data/`. Override with `--dir`, `--db`, or `HOMESTEAD_DIR`.
- **`homestead dev`.** Stores data under `./.homestead/data/` inside your project directory so each repository stays isolated. Add `.homestead/` to `.gitignore`.

### Where did the Admin Console go after setting `--public-dir` or `site.mount: root`?

When your frontend owns `/`, Homestead moves the Admin Console to `/_/` (for example, `http://localhost:8787/_/`). Operator sessions (`hs_admin`) and hosted app sessions (`hs_session`) use separate cookies, so you can stay signed into `/_/` while testing `/` as a signed-out visitor or regular user.

---

## Remote access, HTTPS, and passkeys

### Devices on my LAN cannot reach Homestead

By default, `homestead serve` binds to `127.0.0.1:8787` (loopback only). Pass `--listen 0.0.0.0:8787` and open TCP `8787` in your local firewall.

### Passkeys fail or say "Passkeys need HTTPS"

Browsers allow WebAuthn passkeys only on `http://localhost` or an HTTPS origin, not on `http://192.168.x.x:8787`. Put Homestead behind Caddy, nginx, Tailscale, or Cloudflare Tunnel and pass `--origin https://your-domain`. See [Going to production](production.md).

### SSE streams (`watch()`, `/mcp`, `hs.ai.stream()`) stall behind nginx

Your reverse proxy is buffering responses. Add `proxy_buffering off; proxy_cache off; proxy_read_timeout 3600s;` in nginx, or `flush_interval -1` in Caddy. See [HTTPS reverse proxies and tunnels](production.md#https-reverse-proxies-and-tunnels).

---

## Sign-in, users, and recovery

### A user is locked out or lost their device

Open **Users & Auth** (`#/users`) in the Admin Console, select the user, and click **Revoke sessions**. Homestead disconnects active cookies, SSE streams, and MCP sessions right away. Then set a new password or generate a one-time reset token.

### I am the operator and locked myself out

- **With shell access to the server.** Run `homestead superuser upsert --email admin@example.com --password 'new-strong-password'` pointing at your `--dir` or `--db`.
- **With your emergency recovery key.** Click **Use your recovery key** on the sign-in screen (or call `POST /v1/sessions:recover`), then reset your password or register a new passkey right away.

### I forgot to save my emergency recovery key during setup

If you can still sign in as a superuser, open **Settings**, then **Backups** (`#/settings`). Generate a new recovery key, save it in a password manager, and click **Back up now** so your latest snapshot uses the new key. Older snapshots still require the previous key.

---

## AI agents, MCP, and guardrails

### Why did an agent write return `202 Accepted` instead of `200 OK`?

A tri-state rule (`require_proposal`), a `<collection>:propose` scope, a `before_*` hook, or the global `propose_only` kill switch routed the write to the Review Inbox (`#/inbox`).

- Inspect the matching rule with `homestead explain --verb update --resource <collection>/<id> --actor apps/<agent-id>`.
- New collections default to `delete.require_proposal = "actor.is_agent"`, so agents always require approval before deleting unless you change that rule.

### Why is an agent receiving `503`, `429`, or `403`?

1. **Check the kill switch.** Run `homestead guardrails get` or open **Agent Activity** (`#/activity`). `paused` returns `503` for all agent calls, and `read_only` returns `403` for all writes.
2. **Check per-agent velocity limits.** `429` means the agent reached `max_writes_per_hour` or `max_deletes_per_day` with `on_limit: deny`.
3. **Simulate the policy.** Run `homestead explain` (or MCP `explain_policy`) to trace scopes, grants, and CEL rules.
4. **Check agent restrictions.** Agent principals (`actor.is_agent`) always receive `403` if they attempt to approve proposals, edit hooks, workers, or schedules, or change auth settings.

### Cloud assistants (`claude.ai`, `chatgpt.com`) cannot reach `/mcp`

Cloud assistants run on remote servers and cannot reach `http://localhost:8787/mcp`. Expose Homestead over HTTPS with Caddy, nginx, Tailscale Funnel, or Cloudflare Tunnel, and start it with `--origin https://your-domain` so OAuth 2.1 discovery advertises `https://your-domain/mcp`.

---

## Brokered AI and Pull Workers

### `hs.ai`, AI hooks, or `/v1/ai/openai/v1` are not responding

Open **Integrations** (`#/integrations`) in the Admin Console:

- Confirm that at least one provider (local Ollama, LM Studio, or a cloud API key) is configured and passes **Test**.
- Confirm that the caller's token includes `ai:use` (plus `ai:vision` and `blobs:read` when passing blob paths).
- If `local_only` is enabled on that app, cloud tiers stay blocked until you configure a local model or turn off `local_only`.

### My Pull Worker is not receiving invocations (or sync hooks fail with `503`)

- Confirm that the worker process is running with its `hbw_` token (`homestead worker list` shows online status and `last_heartbeat_time`).
- For `fail_closed` synchronous `before_*` hooks, Homestead returns `503` right away when no worker is online rather than waiting for `timeout_ms`.
- Check failed jobs with `homestead invocation list --status dead_letter` and replay them with `homestead invocation replay <id>`.

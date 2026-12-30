# Going to Production

Because Homestead ships as a single Rust binary backed by one SQLite database, production deployment is refreshingly simple: run `homestead serve` on a Linux VPS, container, or home server behind an HTTPS reverse proxy or tunnel, and pass `--origin https://your-domain`.

---

## 1. The One Flag That Matters Most: `--origin`

By default, `homestead serve` binds to `127.0.0.1:8787` and advertises `http://localhost:8787`. In production, keep Homestead bound to localhost behind your HTTPS terminator and pass your public HTTPS URL to `--origin`:

```sh
homestead serve \
  --dir /var/lib/homestead \
  --listen 127.0.0.1:8787 \
  --origin https://api.example.com \
  --public-dir /var/www/app/dist
```

Setting `--origin https://api.example.com` ensures:
- **Secure cookies (`__Host-hs_admin`, `__Host-hs_session`)** use `Secure` + `SameSite` flags properly.
- **WebAuthn passkeys** bind to `api.example.com`.
- **OAuth 2.1 & MCP discovery** (`/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server`) advertise your HTTPS URL so cloud assistants (`claude.ai`, `chatgpt.com`) and external SPAs can connect.

---

## 2. HTTPS Reverse Proxies & Tunnels

Choose whichever edge layer fits your infrastructure. Make sure **response buffering is disabled for Server-Sent Events (SSE)** so `/v1/changes:stream`, `/mcp`, and `hs.ai.stream()` flush events immediately.

<!-- tabs:start -->
#### Caddy (Recommended — Automatic HTTPS)
Caddy automatically provisions and renews TLS certificates and handles SSE streaming cleanly out of the box:

```txt title="Caddyfile"
api.example.com {
    reverse_proxy 127.0.0.1:8787 {
        flush_interval -1
    }
}
```

#### nginx
Disable proxy buffering so SSE streams (`/v1/changes:stream`, `/mcp`) and long-polling Pull Workers (`:poll`) don't stall:

```nginx
server {
    listen 443 ssl http2;
    server_name api.example.com;

    ssl_certificate     /etc/letsencrypt/live/api.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/api.example.com/privkey.pem;

    client_max_body_size 100M;

    location / {
        proxy_pass http://127.0.0.1:8787;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;

        # Required for SSE (/v1/changes:stream, /mcp) & Pull Worker long-polling
        proxy_buffering off;
        proxy_cache off;
        proxy_read_timeout 3600s;
    }
}
```

#### Cloudflare Tunnel (Zero Open Ports)
Expose a home server or private VPC instance over HTTPS without opening inbound firewall ports:

```sh
# 1. Start Homestead pointing at your Cloudflare Tunnel hostname
homestead serve \
  --listen 127.0.0.1:8787 \
  --origin https://homestead.example.com

# 2. Point your cloudflared ingress rule at http://127.0.0.1:8787
cloudflared tunnel run my-homestead
```

#### Tailscale Serve / Funnel
For a private tailnet (Serve) or public HTTPS endpoint for cloud MCP assistants (Funnel):

```sh
# Replace with your MagicDNS hostname
homestead serve \
  --listen 127.0.0.1:8787 \
  --origin https://my-box.tailnet-name.ts.net

# Private to your Tailscale network:
tailscale serve --bg 8787

# Or publicly reachable (e.g. for claude.ai / chatgpt.com MCP):
tailscale funnel --bg 8787
```
<!-- tabs:end -->

---

## 3. Running as a Service (Docker Compose or `systemd`)

<!-- tabs:start -->
#### Docker Compose + Caddy
```yaml
services:
  homestead:
    image: ghcr.io/myhomestead/homestead:0.3.0
    restart: unless-stopped
    environment:
      HOMESTEAD_DIR: /data
      HOMESTEAD_SUPERUSER_EMAIL: admin@example.com
      HOMESTEAD_SUPERUSER_PASSWORD: ${HOMESTEAD_SUPERUSER_PASSWORD}
    command:
      - serve
      - --listen=0.0.0.0:8787
      - --origin=https://api.example.com
    volumes:
      - homestead-data:/data

  caddy:
    image: caddy:2
    restart: unless-stopped
    ports:
      - "80:80"
      - "443:443"
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - caddy-data:/data
    depends_on:
      - homestead

volumes:
  homestead-data:
  caddy-data:
```

> [!TIP]
> Pin to an explicit version tag (e.g. `ghcr.io/myhomestead/homestead:0.3.0`) in production rather than `:latest` so upgrades are deliberate.

#### `systemd` (Linux VPS)
Create `/etc/systemd/system/homestead.service`:

```ini
[Unit]
Description=Homestead Backend
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=homestead
Group=homestead
WorkingDirectory=/var/lib/homestead
Environment=HOMESTEAD_DIR=/var/lib/homestead
ExecStart=/usr/local/bin/homestead serve \
  --dir /var/lib/homestead \
  --listen 127.0.0.1:8787 \
  --origin https://api.example.com
Restart=on-failure
RestartSec=3
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
```

```sh
sudo useradd --system --home /var/lib/homestead --create-home homestead
sudo systemctl daemon-reload
sudo systemctl enable --now homestead
sudo journalctl -u homestead -f
```
<!-- tabs:end -->

---

## 4. SQLite Sizing, Storage & Performance Notes

- **Use local SSD storage:** Keep `homestead.db` on a local NVMe/SSD volume—never on NFS, SMB, or FUSE network mounts, where SQLite WAL locking is unsafe or slow.
- **File descriptors:** Set `LimitNOFILE=65536` (as in the `systemd` unit above) if you expect thousands of concurrent SSE `/v1/changes:stream` or `/mcp` clients.
- **Single-process writer:** Always run **one** `homestead serve` process per SQLite database file. Scale vertically (CPU/RAM/fast NVMe); Homestead caches group membership graphs in memory (~50 ns lookup) and pushes standard `owner_and_grants` filters down to indexed SQLite queries.
- **Apply schema updates safely:** Run `homestead apply -f homestead.yaml --dry-run` in CI before deploying manifest changes to production.

---

## 5. Production Security Checklist

Before opening your server to real users and AI agents:

- [ ] **HTTPS + `--origin` configured** and Homestead bound to `127.0.0.1:8787` (or container-internal network) behind your reverse proxy.
- [ ] **Emergency recovery key saved** in your password manager (**Settings → Backups**), and automated daily encrypted backups pointing to off-machine/synced storage—verified with `homestead backup verify --recovery-key ...`.
- [ ] **`signup_mode` reviewed** (`invite_only` or `closed` if your app isn't open public registration).
- [ ] **Collection policies audited** with `homestead explain`: confirm anonymous `allow` rules exist only on intentionally public collections, and `delete.require_proposal = "actor.is_agent"` is intact.
- [ ] **Per-agent velocity limits configured** (`homestead guardrails limits <app-id> --max-writes-per-hour ...`) so runaway agents trip into `propose_only` or `429` automatically.
- [ ] **Local-only AI locks set** (`local_only: true`) for any app or agent handling sensitive records if cloud providers are also configured.
- [ ] **HTTP webhook secrets set** and `HOMESTEAD_ALLOW_LOCAL_HOOK_URLS` left **unset** in production.
- [ ] **External SPAs:** External browser apps authenticate via OAuth 2.1 PKCE using Homestead's built-in [Bearer-Only CORS](authentication.md#bearer-only-cors-for-external-apps) (no cross-origin cookies).

---

## Next Steps

<!-- cards:start -->
- [Backups & Recovery](backups.md) — Configure encrypted deduplicated snapshots and test restoring to a fresh machine.
- [Guardrails, Kill Switch & Undo](guardrails.md) — Set up agent rate limits and live incident controls.
- [Troubleshooting & FAQ](troubleshooting.md) — Fix common HTTPS, passkey, and reverse-proxy snags.
<!-- cards:end -->

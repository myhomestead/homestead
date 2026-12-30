# Going to production

Homestead ships as a single Rust binary backed by one SQLite database. To deploy it, run `homestead serve` on a Linux VPS, container, or home server behind an HTTPS reverse proxy or tunnel, and pass `--origin https://your-domain`.

---

## Set `--origin` for production

By default, `homestead serve` binds to `127.0.0.1:8787` and advertises `http://localhost:8787`. In production, keep Homestead bound to localhost behind your HTTPS proxy and pass your public HTTPS URL to `--origin`:

```sh
homestead serve \
  --dir /var/lib/homestead \
  --listen 127.0.0.1:8787 \
  --origin https://api.example.com \
  --public-dir /var/www/app/dist
```

Setting `--origin https://api.example.com` ensures three things:

- **Secure cookies.** `__Host-hs_admin` and `__Host-hs_session` set the `Secure` and `SameSite` flags correctly.
- **Passkey binding.** WebAuthn passkeys bind to `api.example.com`.
- **OAuth 2.1 and MCP discovery.** `/.well-known/oauth-protected-resource` and `/.well-known/oauth-authorization-server` advertise your HTTPS URL so cloud assistants (`claude.ai`, `chatgpt.com`) and external SPAs can connect.

### Separate-origin frontend CORS (`--cors-origins`)

By default, `/v1/*` accepts browser CORS requests only from loopback dev origins, mounted Blueprint app hosts, and approved OAuth 2.1 client origins. If your SPA is hosted on a separate origin (for example, Cloudflare Pages or Vercel at `https://app.example.com`) and calls `POST /v1/auth:signInWithPassword` or `/v1/*` directly with Bearer tokens, allowlist it explicitly via `--cors-origins` or `HOMESTEAD_CORS_ORIGINS`:

```sh
homestead serve \
  --listen 127.0.0.1:8787 \
  --origin https://api.example.com \
  --cors-origins https://app.example.com,https://staging.example.com
```

Wildcards (`*`) are rejected, and CORS remains strictly Bearer-only (`Access-Control-Allow-Credentials` is never set, so cookies cannot be sent cross-origin).

---

## HTTPS reverse proxies and tunnels

Choose the edge layer that fits your setup. Disable response buffering for Server-Sent Events (SSE) so `/v1/changes:stream`, `/mcp`, and `hs.ai.stream()` flush events immediately.

<!-- tabs:start -->
#### Caddy (recommended, automatic HTTPS)
Caddy provisions and renews TLS certificates automatically and streams SSE without extra configuration:

```txt title="Caddyfile"
api.example.com {
    reverse_proxy 127.0.0.1:8787 {
        flush_interval -1
    }
}
```

#### nginx
Disable proxy buffering so SSE streams (`/v1/changes:stream`, `/mcp`) and long-polling Pull Workers (`:poll`) do not stall:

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

        # Required for SSE (/v1/changes:stream, /mcp) and Pull Worker long-polling
        proxy_buffering off;
        proxy_cache off;
        proxy_read_timeout 3600s;
    }
}
```

#### Cloudflare Tunnel (zero open ports)
Expose a home server or private VPC instance over HTTPS without opening inbound firewall ports:

```sh
# 1. Start Homestead pointing at your Cloudflare Tunnel hostname
homestead serve \
  --listen 127.0.0.1:8787 \
  --origin https://homestead.example.com

# 2. Point your cloudflared ingress rule at http://127.0.0.1:8787
cloudflared tunnel run my-homestead
```

#### Tailscale Serve and Funnel
Use Tailscale Serve for a private tailnet, or Tailscale Funnel for a public HTTPS endpoint that cloud MCP assistants can reach:

```sh
# Replace with your MagicDNS hostname
homestead serve \
  --listen 127.0.0.1:8787 \
  --origin https://my-box.tailnet-name.ts.net

# Private to your Tailscale network:
tailscale serve --bg 8787

# Or publicly reachable (for example, claude.ai and chatgpt.com MCP):
tailscale funnel --bg 8787
```
<!-- tabs:end -->

---

## Run as a service

<!-- tabs:start -->
#### Docker Compose and Caddy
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
> Pin an explicit version tag such as `ghcr.io/myhomestead/homestead:0.3.0` instead of `:latest` so upgrades are deliberate.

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

## SQLite sizing, storage, and performance

- **Local SSD storage.** Keep `homestead.db` on a local NVMe or SSD volume. Do not place it on NFS, SMB, or FUSE network mounts, where SQLite WAL locking is unsafe or slow.
- **File descriptors.** Set `LimitNOFILE=65536` (as shown in the `systemd` unit above) if you expect thousands of concurrent SSE `/v1/changes:stream` or `/mcp` clients.
- **Single-process writer.** Run one `homestead serve` process per SQLite database file and scale vertically with CPU, RAM, and NVMe storage. Homestead caches group membership graphs in memory (~50 ns lookup) and pushes standard `owner_and_grants` filters down to indexed SQLite queries.
- **Safe schema updates.** Run `homestead apply -f homestead.yaml --dry-run` in CI before deploying manifest changes to production.

---

## Pluggable database storage (Turso / libSQL)

By default, Homestead embeds SQLite locally with zero external dependencies. When deploying Homestead on stateless containers (such as **Cloudflare Containers**, Fly.io, Railway, or multi-replica Docker/Kubernetes) where a local disk volume is unavailable or undesirable, you can build Homestead with the opt-in `turso` Cargo feature and connect to a remote **Turso** (`libsql://...`) or self-hosted `sqld` (`https://...`) database:

```sh
# 1. Build with optional Turso / libSQL support (not compiled into default builds)
cargo build --release -p homestead-cli --features turso

# 2. Configure remote database + R2 blobs + CORS for a separate-origin SPA
export HOMESTEAD_DATABASE_URL="libsql://my-app-org.turso.io"
export HOMESTEAD_DATABASE_AUTH_TOKEN="<turso-auth-token>"
export HOMESTEAD_SUPERUSER_EMAIL="admin@example.com"
export HOMESTEAD_SUPERUSER_PASSWORD="<strong-password>"

# Optional: offload uploaded files to Cloudflare R2 / S3
export HOMESTEAD_BLOB_BACKEND="r2"
export HOMESTEAD_BLOB_S3_BUCKET="my-app-blobs"
export HOMESTEAD_BLOB_S3_ENDPOINT="https://<account-id>.r2.cloudflarestorage.com"
export HOMESTEAD_BLOB_S3_REGION="auto"
export HOMESTEAD_BLOB_S3_ACCESS_KEY_ID="<r2-access-key-id>"
export HOMESTEAD_BLOB_S3_SECRET_ACCESS_KEY="<r2-secret-access-key>"

homestead serve \
  --listen 0.0.0.0:8787 \
  --origin https://api.example.com \
  --cors-origins https://app.example.com
```

### Multi-replica synchronization and backups

When `HOMESTEAD_DATABASE_URL` points to a remote database (`libsql://`, `http://`, or `https://`), Homestead automatically enables multi-replica coordination with zero extra brokers:

- **Real-time SSE and schema propagation:** A lightweight background poller checks `changes.seq` and collection schema fingerprints every `1000ms` (configurable via `HOMESTEAD_REMOTE_POLL_INTERVAL_MS`, or `0` to disable) and wakes local `/v1/changes:stream`, `/v1/changes?wait=...`, MCP subscriptions, and outbox dispatchers when a peer replica commits a write.
- **Bounded cache TTL:** In-memory group membership and compiled CEL policy caches automatically expire after `5000ms` (configurable via `HOMESTEAD_REMOTE_CACHE_TTL_MS`) and invalidate immediately whenever the poller detects peer writes. Local SQLite deployments keep zero-TTL caching with instant in-process invalidation.
- **Backups:** Local SQLite `VACUUM INTO` snapshot/restore commands return `FAILED_PRECONDITION` on remote databases; use your Turso / `sqld` provider's point-in-time recovery and native snapshots instead.

### Stateless cloud container example (Cloudflare Containers + Turso + R2)

Pair a static SPA on Cloudflare Pages/Workers Assets with a stateless Homestead container backed by Turso + Cloudflare R2:

- **Database:** Turso (`HOMESTEAD_DATABASE_URL=libsql://...`, `HOMESTEAD_DATABASE_AUTH_TOKEN`)
- **Blobs:** Cloudflare R2 (`HOMESTEAD_BLOB_BACKEND=r2`, `HOMESTEAD_BLOB_S3_*`)
- **Transactional email:** Register `auth_invite_created` / `auth_password_reset_requested` / `auth_email_verification_requested` HTTP hooks pointing to a small Cloudflare Worker using Cloudflare Email Service (or Resend/Postmark).
- **Frontend:** Host the SPA on your custom domain and allowlist it with `--cors-origins https://app.example.com` (or serve it directly from Homestead with `--public-dir`).

---

## Pluggable blob storage (Cloudflare R2 and S3)

By default, uploaded blobs are stored content-addressed under `<db>.files/<2-hex>/<sha256>`. To offload uploaded files to **Cloudflare R2**, AWS S3, Tigris, Backblaze B2, or MinIO while keeping SQLite metadata, Permissions v2 authorization, HTTP Range streaming, and deduplication intact, configure the S3-compatible blob backend via environment variables or CLI flags:

```sh
export HOMESTEAD_BLOB_BACKEND=r2
export HOMESTEAD_BLOB_S3_BUCKET=my-app-blobs
export HOMESTEAD_BLOB_S3_ENDPOINT=https://<account-id>.r2.cloudflarestorage.com
export HOMESTEAD_BLOB_S3_REGION=auto
export HOMESTEAD_BLOB_S3_PREFIX=prod/blobs
export HOMESTEAD_BLOB_S3_ACCESS_KEY_ID=<r2-access-key-id>
export HOMESTEAD_BLOB_S3_SECRET_ACCESS_KEY=<r2-secret-access-key>

homestead serve --listen 127.0.0.1:8787 --origin https://api.example.com
```

Notes:
- Objects are written using AWS SigV4 with content-addressed keys (`[prefix/]<sha256[..2]>/<sha256>`) and verified `x-amz-content-sha256` payload hashes.
- Downloads stream through Homestead with full Permissions v2 enforcement, `If-None-Match` (`304 Not Modified`), `HEAD`, and `Range` (`206 Partial Content`) support.
- Credentials are read strictly from environment variables (`HOMESTEAD_BLOB_S3_ACCESS_KEY_ID` / `HOMESTEAD_BLOB_S3_SECRET_ACCESS_KEY`, falling back to `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY`) and never logged. Set `HOMESTEAD_BLOB_S3_PATH_STYLE=false` if your provider requires virtual-hosted bucket URLs.

---

## Production security checklist

Check each item before opening your server to users and AI agents:

- [ ] **HTTPS and `--origin` configured.** Homestead is bound to `127.0.0.1:8787` (or a container-internal network) behind your reverse proxy.
- [ ] **Recovery key and verified backups.** Your emergency recovery key is saved in a password manager (**Settings**, then **Backups**), automated daily encrypted backups write to off-machine or synced storage, and `homestead backup verify --recovery-key ...` passes.
- [ ] **`signup_mode` reviewed.** Set to `invite_only` or `closed` if your app does not allow open public registration.
- [ ] **Collection policies audited.** Run `homestead explain` to confirm anonymous `allow` rules exist only on public collections and `delete.require_proposal = "actor.is_agent"` is intact.
- [ ] **Per-agent velocity limits set.** Run `homestead guardrails limits <app-id> --max-writes-per-hour ...` so runaway agents trip into `propose_only` or `429` automatically.
- [ ] **Local-only AI locks set.** Set `local_only: true` on any app or agent handling sensitive records if cloud AI providers are configured.
- [ ] **Webhook security enforced.** HTTP webhook secrets are set, and `HOMESTEAD_ALLOW_LOCAL_HOOK_URLS` is unset in production.
- [ ] **External SPAs configured.** External browser apps authenticate with OAuth 2.1 PKCE using Homestead's built-in [Bearer-only CORS](authentication.md#bearer-only-cors-for-external-apps) without cross-origin cookies.

---

## Next steps

<!-- cards:start -->
- [Backups and recovery](backups.md): Configure encrypted deduplicated snapshots and test restoring to a fresh machine.
- [Guardrails, kill switch, and undo](guardrails.md): Set up agent rate limits and live incident controls.
- [Troubleshooting and FAQ](troubleshooting.md): Fix common HTTPS, passkey, and reverse-proxy problems.
<!-- cards:end -->

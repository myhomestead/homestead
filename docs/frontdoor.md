# Remote Access & The Front Door

Homestead supports three clean modes under **Remote Access** (`#/front-door`):

| Mode | Best for | Tradeoff |
| --- | --- | --- |
| **At Home Only** *(default)* | Strict local-only households | Works on home Wi-Fi only (QR sign-in & 6-digit pairing) |
| **Tailscale** *(1-click)* | Private encrypted mesh for your own devices & local agents | Requires Tailscale on each device; no guest invite links or cloud web MCP |
| **Cloudflare Tunnel (Free Front Door)** | Public HTTPS on your own domain with zero server to rent or maintain — unlocks family phones without VPNs, guest invite links, and `claude.ai` / `chatgpt.com` MCP | Cloudflare terminates TLS at its edge, so Cloudflare can see traffic passing through the tunnel |

---

## Setting Up Cloudflare Tunnel (Recommended for Public Access)

Cloudflare Tunnel is free and requires no VPS, open router ports, or TLS
certificate management:

1. Open **Remote Access** (`#/front-door`) in your Homestead admin console.
2. Create a scoped API token in [Cloudflare API Tokens](https://dash.cloudflare.com/profile/api-tokens) with two permissions:
   - **Zone → DNS → Edit**
   - **Account → Cloudflare Tunnel → Edit**
3. Paste the token and click **Load domains** (`POST /v1/homestead/front-door:listZones`) to pick your domain from the dropdown.
4. Choose a subdomain (e.g. `ellis` → `https://ellis.example.com`), ensure `cloudflared` is installed (`brew install cloudflared`), and click **Turn on Cloudflare Front Door**.

Homestead automatically:
- Creates a Cloudflare-managed tunnel routed to `127.0.0.1:8789`.
- Creates DNS records for `{name}.{domain}` and `{app}--{name}.{domain}` for each installed app (keeping them synced whenever apps are installed or removed).
- Supervises `cloudflared tunnel --no-autoupdate run` with the tunnel token passed strictly via `TUNNEL_TOKEN` (never CLI args).
- Marks every request arriving on the front-door port as remote so local desk sign-in is never available externally.

Removing the front door (`POST /v1/homestead/front-door:remove`) stops `cloudflared`, deletes the tunnel and DNS records, and wipes stored tokens cleanly.

---

## Setting Up Tailscale (1-Click Private Mesh)

If Tailscale is installed and signed in on the computer running Homestead, click
**Enable Tailscale** under **Remote Access** (`POST /v1/homestead/tailscale:enable`).
Homestead serves HTTPS directly over your private Tailnet (`https://<machine>.<tailnet>.ts.net`)
with zero public exposure and zero third-party TLS termination.

---

## Home Wi-Fi Device Pairing

Phones on the same Wi-Fi network connect without any tunnel or VPN:
- Scan the QR code shown during onboarding or in **People & Sharing**.
- Or approve the 6-digit pairing code shown on the phone directly from the admin banner (`/v1/device-pairings`).

---

## Advanced: Self-Hosted End-to-End Encrypted Relay (`homestead-relay`)

For power users who want a public HTTPS front door where **TLS terminates on
the home computer** (zero-knowledge SNI splicing), the optional `crates/relay`
binary can be run on any Linux server:

```sh
homestead-relay --domain front.example --registry /var/lib/homestead/names.json \
  --hubs 0.0.0.0:7835 --tls 0.0.0.0:443 --http 0.0.0.0:80
```

Configure the hub to use it via `POST /v1/homestead/front-door:setUp` with
`{"provider": "shared", "name": "ellis", "connect_uri": "homestead-relay://front.example:7835?fp=<sha256>"}`.
Optional mutual TLS (`mtls: "required"`) is supported on relay front doors via
`PATCH /v1/homestead/front-door`.

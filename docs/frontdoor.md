# Remote Access & The Front Door

Homestead supports four ways to connect under **Remote Access** (`#/front-door`),
so you can stay 100% local or share sandboxed household apps and guest surfaces
with extended family safely from anywhere.

| Mode | Best for | Tradeoff |
| --- | --- | --- |
| **At Home Only** *(default)* | Strict local-only households | Works on home Wi-Fi only (QR sign-in & 6-digit pairing) |
| **Tailscale** *(1-click)* | Private encrypted mesh for your own devices & local agents | Requires Tailscale on each device; no public guest invite links or cloud web MCP |
| **Cloudflare Tunnel** | Free public HTTPS on your own domain with zero server to rent or maintain — unlocks family phones without VPNs, guest invite links, and `claude.ai` / `chatgpt.com` MCP | Cloudflare terminates TLS at its edge, so Cloudflare can see traffic passing through the tunnel |
| **E2E Encrypted Relay (`homestead-relay`)** | Public HTTPS front door where **TLS terminates on your computer at home** — zero-knowledge relay for sharing sandboxed apps with extended family | Requires a shared relay link (`homestead-relay://…`) or running `homestead-relay` on a small VPS |

---

## E2E Encrypted Relay (End-to-End Encrypted Front Door)

The relay (`crates/relay`) combines with Homestead's zero-network app sandboxes
to give you a strong privacy story when sharing household apps with family
outside your home:

1. Your hub dials **outbound** to the relay — no router port forwarding or open
   inbound firewall rules.
2. The relay inspects only the TLS SNI hostname and splices encrypted bytes
   straight to your hub. **TLS terminates on your computer at home** using a
   certificate owned by your Homestead, so the relay operator cannot read your
   family's data or sessions.
3. Extended family members open your Homestead's HTTPS address on their phone
   with zero VPN setup, sign in via invite QR/link or passkey, and only see the
   apps or guest surfaces you shared with them.

### Connecting to a Relay
In **Remote Access** (`#/front-door`), select **E2E Encrypted Relay**, paste a
relay invite URI (`homestead-relay://front.example:7835?fp=<sha256>`), pick a
name (e.g. `ellis` → `https://ellis.front.example`), and click **Connect**.

### Running Your Own `homestead-relay`
Any small Linux VPS with ports `443`, `80`, and `7835` can host a relay for
your family or friends:

```sh
homestead-relay --domain front.example \
  --registry /var/lib/homestead/names.json \
  --hubs 0.0.0.0:7835 --tls 0.0.0.0:443 --http 0.0.0.0:80
```

Configure a hub via the UI or API (`POST /v1/homestead/front-door:setUp` with
`{"provider": "shared", "name": "ellis", "connect_uri": "homestead-relay://front.example:7835?fp=<sha256>"}`).

---

## Setting Up Cloudflare Tunnel (Free Public HTTPS on Your Own Domain)

Cloudflare Tunnel is free and requires no VPS, open router ports, or manual TLS
certificates:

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
- Marks every request arriving on the front-door port as remote so local desktop sign-in is never available externally.

Removing the front door (`POST /v1/homestead/front-door:remove`) stops
`cloudflared`, deletes the tunnel and DNS records, and wipes stored tokens
cleanly.

---

## Setting Up Tailscale (1-Click Private Mesh)

If Tailscale is installed and signed in on the computer running Homestead, click
**Enable Tailscale** under **Remote Access** (`POST /v1/homestead/tailscale:enable`).
Homestead serves HTTPS directly over your private Tailnet
(`https://<machine>.<tailnet>.ts.net`) with zero public exposure and zero
third-party TLS termination.

---

## Home Wi-Fi Device Pairing

Phones on the same Wi-Fi network connect without any tunnel, relay, or VPN:
- Scan the QR code shown during onboarding or in **People & Invites**.
- Or approve the 6-digit pairing code shown on the phone directly from the
  admin console (`/v1/device-pairings`).

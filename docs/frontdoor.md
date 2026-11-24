# The front door

The front door lets family and guests reach a Homestead from anywhere. It's
optional: a Homestead can stay local only, or use Tailscale instead.

People see `https://ellis.front.example`. Code and docs call the front
door the **relay** (`crates/relay`, binary `homestead-relay`).

## How it works

```
visitor ──TLS──▶ relay :443 ──(splice)──▶ hub (ends TLS, serves the API)
                    ▲                         │
                    └──── control connection ─┘  (the hub dials out)
```

1. The hub dials out to the relay's hub port and keeps a **control
   connection** open, so nothing at home needs an open port.
2. It claims its name by signing a challenge with its own Ed25519 key. The
   relay remembers which key owns each name, so nobody else can take it.
3. A visitor connects to `ellis.front.example:443`. The relay reads **only
   the server name** from the TLS ClientHello. It then asks the hub to dial
   back a **data connection** for this visitor and splices the two together.
4. The hub ends TLS with its own certificate, so the relay sees only
   encrypted bytes. A relay that's broken into can drop or delay traffic,
   but it can't read it, and it can't change it without the visitor's
   browser noticing.
5. On port 80, the relay routes by `Host` the same way. The hub answers
   Let's Encrypt HTTP-01 challenges there and sends everything else to
   HTTPS.

App pages are on their own names (`chores.apps.ellis.front.example`) and
come through the same way. The hub gets a certificate for each installed
app on its first visit. It never asks for one for a name that isn't its
own or an installed app's, so visitors can't burn its Let's Encrypt quota.

Requests that arrive through the front door never count as "this
computer," even if the relay claims a loopback address. So local sign-in
works only at the desk.

## Turning it on

In the console: **Settings → Anywhere, through the front door → Set up a
front door**. The wizard offers your own DigitalOcean server (about $4 a
month, nobody can read the traffic) or Cloudflare Tunnel (free, Cloudflare
can see the traffic). It asks for a domain and a token, shows each step as
it runs, and has **Remove the front door** afterwards. The sections below
describe both, and the manual way with a relay address someone gave you:

```http
PATCH /v1/homestead
{"remote_access": "relay",
 "front_door": {"relay": "front.example:7835", "name": "ellis",
                "fingerprint": "<64-char SHA-256 printed by homestead-relay>"}}
```

- `domain` defaults to the relay's host name.
- `fingerprint` pins the relay's hub-port TLS certificate (SHA-256). The
  DigitalOcean wizard pins it automatically; manual relays print it at
  startup. Both control and data connections to port 7835 run over TLS, and
  data dial-backs authenticate with a per-session secret.
- `certificates` is `acme` (Let's Encrypt, the default), `acme-staging`
  for trying things out, or `self-signed` for development.
- It takes effect the next time the hub starts. The Homestead's address
  (`origin`) becomes `https://ellis.front.example`, and passkeys, invite
  links and app pages all use that address.
- `GET /v1/homestead` reports `front_door.status.state`: `connecting`,
  `connected` or `error`, with any certificate error.
- On the computer itself, the desktop app still opens the console at
  `http://localhost:8787` and signs in with the local key.

Certificates are kept in `<db>.certs/` with mode 0600, checked every 12 hours
(and whenever an app is installed), and renewed automatically 60 days after
they're issued. Front-door HTTPS responses send
`Strict-Transport-Security: max-age=31536000; includeSubDomains` (HSTS). The
Let's Encrypt account is kept in the hub's settings, and `GET /v1/homestead`
exposes the recommended `front_door.caa_record` so DNS can pin issuance to
only this hub's ACME account.

## Optional mTLS (device certificates)

For relay front doors (where the hub terminates TLS directly), you can turn on
**optional mutual TLS** (`PATCH /v1/homestead/front-door` with
`{"mtls": "required"}`, home-network only). When enabled, any remote visitor
must present a non-revoked client certificate signed by this Homestead's
dedicated Client-Auth CA (`mtls_ca_key_pem`, kept in the `0600` front-door
sidecar) during the TLS handshake before any HTTP request reaches the hub.

- **Native apps (`homestead-client`), CLI, and MCP:** enroll automatically when
  signing in on the home network. Once an app has household approval and a
  non-guest role, it generates a keypair locally (the private key never leaves
  the device), sends a CSR to `POST /v1/sessions/current:issueClientCert`, and
  presents the signed cert automatically over the front door.
- **Web browsers / PWAs:** on Home Wi-Fi, click **Enable remote browser access**
  under **Settings → Remote access & front door** to download an Apple
  `.mobileconfig` profile (iOS/iPadOS/macOS) or password-protected `.p12`
  bundle (Chrome/Firefox/Windows/Android/Linux).
- **Instant revocation:** revoking a cert
  (`DELETE /v1/homestead/front-door/client-certs/{id}`), disconnecting an app
  (`POST /oauth/revoke`), deleting an app, or calling `:revokeAllAccess`
  immediately invalidates the cert on the next TLS handshake.
- **Safety guard:** turning `mtls` to `required` requires at least one active
  enrolled certificate first and is only available for relay front doors
  (Cloudflare Tunnel terminates TLS at Cloudflare's edge).

## Through Cloudflare instead

The console can set up a Cloudflare Tunnel instead of a relay. It's free
and needs no server, but **Cloudflare ends TLS at its edge, so Cloudflare
can read the traffic**. The console says so before anyone picks it.

`POST /v1/homestead/front-door:setUp`:

```json
{"provider": "cloudflare", "api_token": "...", "domain": "example.com", "name": "ellis"}
```

The setup runs in the background, and `GET /v1/homestead/front-door` shows
each step:

1. It looks up the domain's zone, which also names the account.
2. It creates a tunnel that Cloudflare manages, sending every name to the
   hub's front-door port on this computer (127.0.0.1:8789).
3. It points `ellis.example.com`, and `{app}--ellis.example.com` for each
   installed app, at the tunnel.

Apps use these flat names because Cloudflare's free certificate covers only
one level below the domain. Sandbox previews are `{app}--{sandbox}--ellis.example.com`.

**The token** needs Zone **DNS Edit** for the domain and Account
**Cloudflare Tunnel Edit**. The hub keeps it, to add and remove app names as
apps are installed (right away, and checked every 10 minutes).

**cloudflared:**
- The hub runs `cloudflared tunnel --no-autoupdate run` with the tunnel
  token in `TUNNEL_TOKEN`, not on the command line, and restarts it if it
  stops.
- It looks for `cloudflared` beside the hub, on `PATH`, or at the
  `cloudflared_path` setting. The desktop app should bundle it as a Tauri
  sidecar (`bundle.externalBin`), which isn't done yet.

**This computer:** everything that arrives on the front-door port is marked
as coming through the front door, so it never counts as this computer,
whatever `Cf-Connecting-IP` says.

`POST /v1/homestead/front-door:remove` stops `cloudflared`, deletes the
names and the tunnel, and forgets both tokens. Like setup, it takes effect
when the hub restarts.

## On your own DigitalOcean server

The console can also create the family's own relay, so nobody along the
way can read the traffic. It costs about $4 a month for the smallest
server, which includes 500 GiB of transfer.

```json
{"provider": "digitalocean", "api_token": "...", "domain": "example.com", "name": "ellis",
 "dns": "digitalocean" | "cloudflare", "cloudflare_api_token": "...",
 "region": "sfo3", "size": "s-1vcpu-512mb-10gb"}
```

Setup:

1. It checks the token, and that the domain is in DigitalOcean DNS (or
   Cloudflare, with `"dns": "cloudflare"`).
2. It creates the server with a startup script. The script holds no
   secrets. It downloads `homestead-relay`, checks its SHA-256, and runs it
   as a locked-down systemd service with `--owner-key` set to this
   Homestead's public key, so no one else can claim a name on it. It also
   locks the root password, turns off SSH, and opens only ports 80, 443
   and 7835.
3. It waits for the server's address, then adds `ellis.example.com` and
   `*.ellis.example.com` as A records (at Cloudflare they're "DNS only," so
   traffic doesn't pass through Cloudflare), plus a DNS **CAA** record
   pinning issuance for `ellis.example.com` and its subdomains to this hub's
   own Let's Encrypt `accounturi` so even a compromised relay cannot mint a
   certificate.
4. It waits until the relay answers over TLS, pins its certificate
   fingerprint, and turns the front door on for the next start, with Let's
   Encrypt certificates.

If something fails after the server exists, the server is deleted again.

**Tokens:** the hub keeps the DigitalOcean token (and the Cloudflare one,
for DNS there), write-only, so `:remove` can delete the server and records
later.

**The relay binary:** `.github/workflows/relay-release.yml` builds a static
Linux binary and its SHA-256 on `relay-v*` tags. Hubs find it at
`HOMESTEAD_RELAY_URL` and `HOMESTEAD_RELAY_SHA256`, set when they're built,
or at the `relay_download_url` and `relay_sha256` settings. The release has
to be publicly downloadable: the repo is private for now, so publish it
somewhere public first.

## Running a relay

```sh
homestead-relay --domain front.example --registry /var/lib/homestead/names.json \
  --hubs 0.0.0.0:7835 --tls 0.0.0.0:443 --http 0.0.0.0:80
```

Point `front.example` and `*.front.example` at the machine. On first run it
creates a persistent TLS key/cert (`<registry>.tls.pem`, or `--tls-cert`)
for the hub port and prints its SHA-256 fingerprint. The relay keeps no data
except the names file, which maps each name to its owner's public key.

Limits: 1,024 active visitor connections globally, 64 concurrent and
300/min per IP (IPv6 grouped by `/64`), 256 waiting per hub (32 per IP),
64 concurrent hub handshakes, 10-second handshake/first-byte/dial-back
timeouts, and 90-second control-link pong liveness timeout. The hub caps
concurrent front-door visitors at 256 and enforces HTTP header and port-80
timeouts.

## Home Wi-Fi device pairing & LAN HTTPS

Phones on the same Wi-Fi network can connect without a relay:

- **6-digit Wi-Fi device pairing (`/v1/device-pairings`):** Because browsers disallow WebAuthn passkeys over plain HTTP `.local` origins, the sign-in page offers a 6-digit pairing code (`POST /v1/device-pairings`) whenever a device is on HTTP or doesn't have a passkey yet. Signed-in admins see a live approval banner (`GET /v1/device-pairings`) and can approve (`:approve`) or deny (`:deny`) the request for any household member. The waiting phone polls `:claim` with its private `poll_secret` and receives a single-use session cookie once approved.
- **Home Wi-Fi HTTPS (`/v1/homestead/lan-https`):** Runs a dedicated local TLS listener (default port `8788`) while keeping 100% of household traffic inside the local Wi-Fi network (zero relay traffic), unlocking Face ID / Touch ID passkeys, service workers, and installable PWAs on phones:
  - `cloudflare`: Creates DNS-only (`proxied: false`) `A` records for `<name>.<domain>` and `*.apps.<name>.<domain>` pointing to the computer's private LAN IPv4, issues a wildcard Let's Encrypt certificate via DNS-01 (no router ports opened), and automatically updates the `A` records if DHCP changes the LAN IP.
  - `dns_helper`: Plex-style wildcard LAN DNS helper (`POST /v1/lan-dns/register`, `PUT /v1/lan-dns/ip`, `PUT`/`DELETE /v1/lan-dns/txt`) where the private key stays strictly on the home computer.
  - `self_signed`: Instant offline local HTTPS signed by a local Homestead CA (public cert downloadable at `GET /v1/homestead/lan-https/ca.crt`).

## Not done yet

- None of this has run against the real Cloudflare or DigitalOcean APIs;
  the tests use fakes of both.
- Warnings when a server nears its included transfer.
- **Not yet tried against Let's Encrypt itself.** The ACME code compiles
  and follows instant-acme's documented flow, but issuing a real
  certificate needs a public relay. Try `acme-staging` first.
- Optional DNS-01 ACME for wildcard certificates (so sandbox previews can
  also work over the relay without port 80).
- Push notifications and SMS through the front door aren't built.

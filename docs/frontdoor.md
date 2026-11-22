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
 "front_door": {"relay": "front.example:7835", "name": "ellis"}}
```

- `domain` defaults to the relay's host name.
- `certificates` is `acme` (Let's Encrypt, the default), `acme-staging`
  for trying things out, or `self-signed` for development.
- It takes effect the next time the hub starts. The Homestead's address
  (`origin`) becomes `https://ellis.front.example`, and passkeys, invite
  links and app pages all use that address.
- `GET /v1/homestead` reports `front_door.status.state`: `connecting`,
  `connected` or `error`, with any certificate error.
- On the computer itself, the desktop app still opens the console at
  `http://localhost:8787` and signs in with the local key.

Certificates are kept in `<db>.certs/` with mode 0600 and renewed 60 days
after they're issued. The Let's Encrypt account is kept in the hub's
settings.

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
   `*.ellis.example.com` as A records. At Cloudflare they're "DNS only," so
   traffic doesn't pass through Cloudflare.
4. It waits until the relay answers, then turns the front door on for the
   next start, with Let's Encrypt certificates.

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

Point `front.example` and `*.front.example` at the machine. The relay keeps
no data except the names file, which maps each name to its owner's public
key.

Limits: 256 visitors can wait on one hub at a time, and visitors get 10
seconds to send their first bytes. Hubs that don't dial back within 10
seconds lose the visitor.

## Not done yet

- None of this has run against the real Cloudflare or DigitalOcean APIs;
  the tests use fakes of both.
- Warnings when a server nears its included transfer.

- **Not yet tried against Let's Encrypt itself.** The ACME code compiles
  and follows instant-acme's documented flow, but issuing a real
  certificate needs a public relay. Try `acme-staging` first.
- The control connection to the relay is plain TCP. Traffic over it is
  still end-to-end TLS, and names are protected by signatures. But someone
  on the path could see which names are connected, or cut the connection.
  Wrapping it in TLS to the relay's own certificate is next.
- No per-visitor rate limits on the relay beyond the waiting cap.
- Push notifications and SMS through the front door aren't built.

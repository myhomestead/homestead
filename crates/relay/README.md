# Homestead Remote Control (`homestead-remote-control` / `homestead-relay`)

A single-binary, zero-knowledge **end-to-end encrypted TLS SNI-splicing proxy**
that lets your private **Homebase** or **Homestead** server at home be reached
over public HTTPS without opening router ports or exposing plaintext traffic to
the relay operator.

## How It Works

1. Your `homebase` or `homestead` server at home dials **outbound** to
   `homestead-remote-control` over port `7835`.
2. When a browser, mobile client, or cloud MCP assistant connects over HTTPS
   (`:443`), `homestead-remote-control` reads **only** the TLS ClientHello SNI
   hostname and splices the raw encrypted TCP stream straight to your home
   server.
3. **TLS terminates on your computer at home** using a certificate owned by
   your server—so the relay never sees your sessions, tokens, or family data.

## Running Your Own Relay

```sh
cargo install --path crates/relay
homestead-remote-control --domain rc.example.com \
  --registry /var/lib/homestead/names.json \
  --hubs 0.0.0.0:7835 --tls 0.0.0.0:443 --http 0.0.0.0:80
```

Then connect either **`homebase`** or **`homestead`** via **Remote Access →
E2E Encrypted Relay** using the printed `homestead-relay://...` URI.

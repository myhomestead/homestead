//! `homestead-relay`: the front door.
//!
//! Usage: `homestead-relay --domain front.example [--registry names.json]
//! [--hubs 0.0.0.0:7835] [--tls 0.0.0.0:443] [--http 0.0.0.0:80]`
//!
//! Point a wildcard DNS record, `*.front.example`, at this machine.
//! `--owner-key <base64>` makes it one Homestead's own: only that key can
//! claim names.

use homestead_relay::{Config, Relay};

#[tokio::main]
async fn main() {
    let mut domain = None;
    let mut registry = String::from("names.json");
    let mut hubs = String::from("0.0.0.0:7835");
    let mut tls = String::from("0.0.0.0:443");
    let mut http = String::from("0.0.0.0:80");
    let mut owner_key = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next().unwrap_or_else(|| {
                eprintln!("{arg} needs a value");
                std::process::exit(2)
            })
        };
        match arg.as_str() {
            "--domain" => domain = Some(value()),
            "--registry" => registry = value(),
            "--hubs" => hubs = value(),
            "--tls" => tls = value(),
            "--http" => http = value(),
            "--owner-key" => owner_key = Some(value()),
            _ => {
                eprintln!("usage: homestead-relay --domain <domain> [--registry <file>] [--hubs <addr>] [--tls <addr>] [--http <addr>]");
                std::process::exit(2);
            }
        }
    }
    let Some(domain) = domain else {
        eprintln!("--domain is required");
        std::process::exit(2);
    };
    let relay = Relay::new(Config {
        domain: domain.clone(),
        registry: registry.into(),
        owner_key,
    })
    .unwrap_or_else(|e| {
        eprintln!("could not read the name registry: {e}");
        std::process::exit(1);
    });
    let bind = |addr: String| async move {
        tokio::net::TcpListener::bind(&addr)
            .await
            .unwrap_or_else(|e| {
                eprintln!("could not listen on {addr}: {e}");
                std::process::exit(1);
            })
    };
    let (h, t, p) = (
        bind(hubs.clone()).await,
        bind(tls.clone()).await,
        bind(http.clone()).await,
    );
    println!(
        "Front door for *.{domain}: hubs on {hubs}, visitors on {tls} (TLS) and {http} (HTTP)"
    );
    tokio::join!(
        relay.clone().serve_hubs(h),
        relay.clone().serve_tls(t),
        relay.serve_http(p)
    );
}

//! Shared CLI runner for `homestead-remote-control` and `homestead-relay`.

use crate::{Config, Limits, Relay};

pub async fn run_cli(bin_name: &str) {
    let mut domain = None;
    let mut registry = String::from("names.json");
    let mut tls_cert = None;
    let mut hubs = String::from("0.0.0.0:7835");
    let mut tls = String::from("0.0.0.0:443");
    let mut http = String::from("0.0.0.0:80");
    let mut owner_key = None;
    let mut invite_code = None;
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
            "--tls-cert" => tls_cert = Some(value().into()),
            "--hubs" => hubs = value(),
            "--tls" => tls = value(),
            "--http" => http = value(),
            "--owner-key" => owner_key = Some(value()),
            "--invite-code" => invite_code = Some(value()),
            _ => {
                eprintln!("usage: {bin_name} --domain <domain> [--registry <file>] [--tls-cert <file>] [--hubs <addr>] [--tls <addr>] [--http <addr>] [--owner-key <b64>] [--invite-code <code>]");
                std::process::exit(2);
            }
        }
    }
    let Some(domain) = domain else {
        eprintln!("--domain is required");
        std::process::exit(2);
    };
    let hub_port = hubs.rsplit_once(':').map_or("7835", |(_, p)| p);
    let relay = Relay::new(Config {
        domain: domain.clone(),
        registry: registry.into(),
        owner_key,
        invite_code,
        tls_cert,
        limits: Limits::default(),
    })
    .unwrap_or_else(|e| {
        eprintln!("could not start the relay: {e}");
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
        "Remote Control for *.{domain}: hubs on {hubs} (TLS), visitors on {tls} (TLS) and {http} (HTTP)"
    );
    println!("Fingerprint: {}", relay.fingerprint());
    println!(
        "Connect string: {}",
        relay.connect_uri(&format!("{domain}:{hub_port}"))
    );
    tokio::join!(
        relay.clone().serve_hubs(h),
        relay.clone().serve_tls(t),
        relay.serve_http(p)
    );
}

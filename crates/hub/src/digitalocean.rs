//! The front door on the family's own DigitalOcean server, running our
//! relay: a few dollars a month, and nobody along the way can read the
//! traffic.
//!
//! Setting up (in the background, with progress at
//! `GET /v1/homestead/front-door`):
//! 1. Check the DigitalOcean token.
//! 2. Create the smallest server with a startup script. The script installs
//!    `homestead-relay` from a pinned URL, checks its SHA-256, runs it as a
//!    locked-down service that only this Homestead's key can claim names on,
//!    locks the root password and turns off SSH.
//! 3. Wait for its address, then point `{name}.{domain}` and
//!    `*.{name}.{domain}` at it, at DigitalOcean DNS or Cloudflare DNS
//!    ("DNS only", so Cloudflare doesn't see the traffic).
//! 4. Wait until the relay answers.
//!
//! The hub keeps the tokens, write-only, to remove everything later.

use std::time::{Duration, Instant};

use homestead_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::Hub;

const DO_API: &str = "https://api.digitalocean.com/v2";
const CF_API: &str = "https://api.cloudflare.com/client/v4";
/// The smallest Droplet: 1 vCPU, 512 MB, 500 GiB of transfer, $4 a month.
pub const DEFAULT_SIZE: &str = "s-1vcpu-512mb-10gb";
pub const DEFAULT_REGION: &str = "sfo3";
const IMAGE: &str = "ubuntu-24-04-x64";
const HUB_PORT: u16 = 7835;

/// Where the relay binary comes from. Set at build time (`HOMESTEAD_RELAY_URL`,
/// `HOMESTEAD_RELAY_SHA256`) or with the `relay_download_url` and
/// `relay_sha256` settings.
fn relay_release(hub: &Hub) -> Result<(String, String)> {
    let url = hub
        .store
        .setting("relay_download_url")?
        .filter(|s| !s.is_empty())
        .or_else(|| option_env!("HOMESTEAD_RELAY_URL").map(str::to_string));
    let sha = hub
        .store
        .setting("relay_sha256")?
        .filter(|s| !s.is_empty())
        .or_else(|| option_env!("HOMESTEAD_RELAY_SHA256").map(str::to_string));
    match (url, sha) {
        (Some(u), Some(s))
            if u.starts_with("https://")
                && s.len() == 64
                && s.chars().all(|c| c.is_ascii_hexdigit()) =>
        {
            Ok((u, s.to_lowercase()))
        }
        _ => Err(Error::FailedPrecondition(
            "no relay release is set: relay_download_url (https) and relay_sha256 are needed"
                .into(),
        )),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct State {
    pub droplet_id: u64,
    pub ip: String,
    pub region: String,
    /// `digitalocean` or `cloudflare`.
    pub dns: String,
    pub zone: String,
    /// Record IDs, to remove them later.
    pub records: Vec<String>,
    #[serde(default)]
    pub cloudflare_zone_id: String,
}

fn state(hub: &Hub) -> Result<Option<State>> {
    Ok(hub
        .store
        .setting("digitalocean")?
        .and_then(|s| serde_json::from_str(&s).ok()))
}

struct Client {
    base: String,
    token: String,
    agent: ureq::Agent,
    label: &'static str,
}

impl Client {
    fn new(base: String, token: &str, label: &'static str) -> Client {
        Client {
            base,
            token: token.to_string(),
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(30))
                .build(),
            label,
        }
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        let req = self
            .agent
            .request(method, &format!("{}{path}", self.base))
            .set("authorization", &format!("Bearer {}", self.token));
        let res = match body {
            Some(b) => req.send_json(b),
            None => req.call(),
        };
        match res {
            Ok(r) if r.status() == 204 => Ok(Value::Null),
            Ok(r) => r
                .into_json()
                .map_err(|e| Error::Internal(format!("{}: {e}", self.label))),
            Err(ureq::Error::Status(code, r)) => {
                let v: Value = r.into_json().unwrap_or(Value::Null);
                let msg = v["message"]
                    .as_str()
                    .or_else(|| v["errors"][0]["message"].as_str())
                    .unwrap_or("request failed")
                    .to_string();
                Err(match code {
                    401 | 403 => {
                        Error::PermissionDenied(format!("{} refused the token: {msg}", self.label))
                    }
                    404 => Error::NotFound(format!("{}: {msg}", self.label)),
                    _ => Error::FailedPrecondition(format!("{}: {msg}", self.label)),
                })
            }
            Err(e) => Err(Error::FailedPrecondition(format!(
                "couldn't reach {}: {e}",
                self.label
            ))),
        }
    }
}

fn base(hub: &Hub, key: &str, default: &str) -> Result<String> {
    Ok(hub
        .store
        .setting(key)?
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.into()))
}

fn shell_safe(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._:/+=".contains(c))
}

/// The startup script for the server. It has no secrets: only the relay's
/// address, checksum, domain and this Homestead's public key.
pub fn user_data(
    url: &str,
    sha256: &str,
    domain: &str,
    owner_key: &str,
    hub_port: u16,
) -> Result<String> {
    if ![url, sha256, domain, owner_key]
        .iter()
        .all(|s| shell_safe(s))
    {
        return Err(Error::invalid(
            "unexpected characters in the relay settings",
        ));
    }
    Ok(format!(
        r#"#!/bin/bash
# Homestead front door. Made by your Homestead; it holds no secrets.
set -euo pipefail
passwd -l root || true
systemctl disable --now ssh.socket ssh.service 2>/dev/null || true
curl -fsSL --retry 5 -o /usr/local/bin/homestead-relay '{url}'
echo '{sha256}  /usr/local/bin/homestead-relay' | sha256sum -c -
chmod 755 /usr/local/bin/homestead-relay
id homestead >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin homestead
install -d -o homestead -m 700 /var/lib/homestead
cat > /etc/systemd/system/homestead-relay.service <<'UNIT'
[Unit]
Description=Homestead front door
After=network-online.target
Wants=network-online.target

[Service]
User=homestead
ExecStart=/usr/local/bin/homestead-relay --domain {domain} --registry /var/lib/homestead/names.json --owner-key {owner_key} --hubs 0.0.0.0:{hub_port} --tls 0.0.0.0:443 --http 0.0.0.0:80
AmbientCapabilities=CAP_NET_BIND_SERVICE
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
ReadWritePaths=/var/lib/homestead
Restart=always
RestartSec=2

[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable --now homestead-relay
if command -v ufw >/dev/null; then
  ufw default deny incoming; ufw allow 80/tcp; ufw allow 443/tcp; ufw allow {hub_port}/tcp; ufw --force enable
fi
if command -v apt-get >/dev/null; then
  DEBIAN_FRONTEND=noninteractive apt-get update -qq || true
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq unattended-upgrades >/dev/null 2>&1 || true
  systemctl enable --now unattended-upgrades 2>/dev/null || true
fi
"#
    ))
}

pub fn set_up(
    hub: &Hub,
    body: &Value,
    domain: &str,
    name: &str,
    progress: &dyn Fn(&str),
) -> Result<Value> {
    let text = |k: &str| {
        body.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    };
    let do_token = text("api_token");
    if do_token.is_empty() {
        return Err(Error::invalid("api_token (DigitalOcean) is required"));
    }
    let dns = match text("dns").as_str() {
        "" | "digitalocean" => "digitalocean".to_string(),
        "cloudflare" => "cloudflare".to_string(),
        _ => return Err(Error::invalid("dns is digitalocean or cloudflare")),
    };
    let cf_token = text("cloudflare_api_token");
    if dns == "cloudflare" && cf_token.is_empty() {
        return Err(Error::invalid(
            "cloudflare_api_token is required for DNS at Cloudflare",
        ));
    }
    let region = Some(text("region"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_REGION.into());
    let size = Some(text("size"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_SIZE.into());
    let certificates = Some(text("certificates"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "acme".into());
    let hub_port: u16 = hub
        .store
        .setting("relay_hub_port")?
        .and_then(|p| p.parse().ok())
        .unwrap_or(HUB_PORT);
    let poll = Duration::from_millis(
        hub.store
            .setting("provision_poll_ms")?
            .and_then(|p| p.parse().ok())
            .unwrap_or(5000),
    );
    let (url, sha) = relay_release(hub)?;

    let api = Client::new(
        base(hub, "digitalocean_api_base", DO_API)?,
        &do_token,
        "DigitalOcean",
    );
    progress("Checking your DigitalOcean token");
    api.call("GET", "/account", None)?;

    let cf = Client::new(
        base(hub, "cloudflare_api_base", CF_API)?,
        &cf_token,
        "Cloudflare",
    );
    let cf_zone = if dns == "cloudflare" {
        progress(&format!("Finding {domain} at Cloudflare"));
        let zones = cf.call("GET", &format!("/zones?name={domain}"), None)?;
        zones["result"][0]["id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| Error::NotFound(format!("{domain} isn't in this Cloudflare account")))?
    } else {
        progress(&format!(
            "Checking {domain} is in your DigitalOcean account"
        ));
        api.call("GET", &format!("/domains/{domain}"), None)
            .map_err(|_| {
                Error::NotFound(format!(
                    "{domain} isn't in DigitalOcean's DNS; add it there, or choose Cloudflare DNS"
                ))
            })?;
        String::new()
    };

    let key = crate::frontdoor::identity(hub)?;
    let owner = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(key.verifying_key().as_bytes())
    };
    progress("Creating your server");
    let created = api.call(
        "POST",
        "/droplets",
        Some(json!({
            "name": format!("homestead-{name}"),
            "region": region,
            "size": size,
            "image": IMAGE,
            "user_data": user_data(&url, &sha, domain, &owner, hub_port)?,
            "tags": ["homestead"],
            "monitoring": true,
        })),
    )?;
    let droplet_id = created["droplet"]["id"]
        .as_u64()
        .ok_or_else(|| Error::Internal("DigitalOcean didn't return the server".into()))?;
    // From here on, a failure removes the server again.
    let undo = |e: Error| {
        let _ = api.call("DELETE", &format!("/droplets/{droplet_id}"), None);
        e
    };

    progress("Waiting for its address");
    let started = Instant::now();
    let ip = loop {
        let d = api
            .call("GET", &format!("/droplets/{droplet_id}"), None)
            .map_err(undo)?;
        let ip = d["droplet"]["networks"]["v4"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|n| n["type"] == "public")
            .and_then(|n| n["ip_address"].as_str())
            .map(str::to_string);
        if let (Some(ip), "active") = (ip, d["droplet"]["status"].as_str().unwrap_or("")) {
            break ip;
        }
        if started.elapsed() > Duration::from_secs(300) {
            return Err(undo(Error::FailedPrecondition(
                "the server didn't start in 5 minutes".into(),
            )));
        }
        std::thread::sleep(poll);
    };

    let host = format!("{name}.{domain}");
    progress(&format!("Pointing {host} at {ip}"));
    let mut records = Vec::new();
    for label in [name.to_string(), format!("*.{name}")] {
        let id = if dns == "cloudflare" {
            let r = cf
                .call(
                    "POST",
                    &format!("/zones/{cf_zone}/dns_records"),
                    Some(json!({"type": "A", "name": format!("{label}.{domain}"), "content": ip, "proxied": false, "ttl": 300, "comment": "Homestead front door"})),
                )
                .map_err(undo)?;
            r["result"]["id"].as_str().unwrap_or_default().to_string()
        } else {
            let r = api
                .call(
                    "POST",
                    &format!("/domains/{domain}/records"),
                    Some(json!({"type": "A", "name": label, "data": ip, "ttl": 300})),
                )
                .map_err(undo)?;
            r["domain_record"]["id"]
                .as_u64()
                .map(|i| i.to_string())
                .unwrap_or_default()
        };
        records.push(id);
    }

    // Pin certificate issuance for {name}.{domain} (and its subdomains) to this
    // hub's own Let's Encrypt account via a DNS CAA record, so even a
    // compromised relay cannot obtain a certificate for your Homestead.
    let acme_uri = match crate::frontdoor::saved_acme_account_uri(hub) {
        Some(uri) => Some(uri),
        None if certificates != "self-signed" => {
            progress("Locking certificates to this Homestead");
            let handle = tokio::runtime::Handle::try_current()
                .map_err(|e| undo(Error::Internal(e.to_string())))?;
            let (_, uri) = handle
                .block_on(crate::frontdoor::ensure_acme_account(hub, &certificates))
                .map_err(|e| undo(Error::FailedPrecondition(format!("ACME account: {e}"))))?;
            Some(uri)
        }
        None => None,
    };
    if let Some(uri) = acme_uri {
        let value = crate::frontdoor::caa_value(&uri);
        for (tag, val) in [("issue", value.as_str()), ("issuewild", ";")] {
            let id = if dns == "cloudflare" {
                let r = cf
                    .call(
                        "POST",
                        &format!("/zones/{cf_zone}/dns_records"),
                        Some(json!({
                            "type": "CAA",
                            "name": host,
                            "data": {"flags": 0, "tag": tag, "value": val},
                            "ttl": 300,
                            "comment": "Homestead front door certificate lock",
                        })),
                    )
                    .map_err(undo)?;
                r["result"]["id"].as_str().unwrap_or_default().to_string()
            } else {
                let r = api
                    .call(
                        "POST",
                        &format!("/domains/{domain}/records"),
                        Some(json!({
                            "type": "CAA",
                            "name": name,
                            "flags": 0,
                            "tag": tag,
                            "data": val,
                            "ttl": 300,
                        })),
                    )
                    .map_err(undo)?;
                r["domain_record"]["id"]
                    .as_u64()
                    .map(|i| i.to_string())
                    .unwrap_or_default()
            };
            records.push(id);
        }
    }

    let state = State {
        droplet_id,
        ip: ip.clone(),
        region,
        dns: dns.clone(),
        zone: domain.to_string(),
        records,
        cloudflare_zone_id: cf_zone,
    };
    hub.store.put_setting(
        "digitalocean",
        &serde_json::to_string(&state).map_err(|e| Error::Internal(e.to_string()))?,
    )?;
    crate::frontdoor::save_secret(hub, "digitalocean_api_token", &do_token)?;
    if dns == "cloudflare" {
        crate::frontdoor::save_secret(hub, "cloudflare_dns_token", &cf_token)?;
    }

    progress("Waiting for the front door to answer");
    let relay = format!("{ip}:{hub_port}");
    let started = Instant::now();
    let fingerprint = loop {
        if let Some(fp) = probe_relay(&relay) {
            break fp;
        }
        if started.elapsed() > Duration::from_secs(600) {
            return Err(Error::FailedPrecondition(format!(
                "the server is up but its front door hasn't answered at {relay} in 10 minutes. Remove it and try again, or check the relay download address."
            )));
        }
        std::thread::sleep(poll);
    };

    let settings = crate::frontdoor::Settings {
        kind: "relay".into(),
        relay,
        name: name.to_string(),
        domain: domain.to_string(),
        certificates,
        fingerprint,
        invite_code: String::new(),
        connect_uri: String::new(),
    }
    .validate()?;
    crate::frontdoor_api::save(hub, &settings, "digitalocean")?;
    Ok(json!({"origin": settings.origin(), "ip": ip, "droplet_id": droplet_id}))
}

/// Checks a DigitalOcean token and lists domains managed in DigitalOcean DNS.
pub fn check_token(hub: &Hub, token: &str) -> Result<Vec<String>> {
    let token = token.trim();
    if token.is_empty() {
        return Err(Error::invalid("api_token is required"));
    }
    let api = Client::new(
        base(hub, "digitalocean_api_base", DO_API)?,
        token,
        "DigitalOcean",
    );
    api.call("GET", "/account", None)?;
    let domains = match api.call("GET", "/domains?per_page=100", None) {
        Ok(v) => v["domains"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d["name"].as_str().map(str::to_string))
            .collect::<Vec<_>>(),
        Err(_) => Vec::new(),
    };
    let mut domains = domains;
    domains.sort();
    domains.dedup();
    Ok(domains)
}

/// Connects to a newly provisioned relay over TLS, checks that it greets a hub
/// with a challenge, and returns its leaf certificate's SHA-256 fingerprint.
fn probe_relay(addr: &str) -> Option<String> {
    use std::io::{BufRead, Write};
    use std::sync::{Arc, Mutex};
    let sock = addr.parse::<std::net::SocketAddr>().ok()?;
    let tcp = std::net::TcpStream::connect_timeout(&sock, Duration::from_secs(5)).ok()?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(5)));
    let seen = Arc::new(Mutex::new(None));
    let cfg = Arc::new(homestead_relay::probe_tls_config(seen.clone()));
    let conn = rustls::ClientConnection::new(cfg, homestead_relay::relay_server_name()).ok()?;
    let mut tls = rustls::StreamOwned::new(conn, tcp);
    tls.write_all(b"{\"hello\":1}\n").ok()?;
    tls.flush().ok()?;
    let mut line = String::new();
    std::io::BufReader::new(tls).read_line(&mut line).ok()?;
    if !line.contains("challenge") {
        return None;
    }
    let fp = seen.lock().ok()?.clone();
    fp
}

/// Deletes the server and its DNS records.
pub fn remove(hub: &Hub, token: &str) -> Result<()> {
    let Some(state) = state(hub)? else {
        return Ok(());
    };
    let stored = crate::frontdoor::load_secret(hub, "digitalocean_api_token")?.unwrap_or_default();
    let token = if token.is_empty() {
        stored
    } else {
        token.to_string()
    };
    let api = Client::new(
        base(hub, "digitalocean_api_base", DO_API)?,
        &token,
        "DigitalOcean",
    );
    if state.dns == "cloudflare" {
        let cf_token = crate::frontdoor::load_secret(hub, "cloudflare_dns_token")?.unwrap_or_default();
        let cf = Client::new(
            base(hub, "cloudflare_api_base", CF_API)?,
            &cf_token,
            "Cloudflare",
        );
        for id in &state.records {
            let _ = cf.call(
                "DELETE",
                &format!("/zones/{}/dns_records/{id}", state.cloudflare_zone_id),
                None,
            );
        }
    } else {
        for id in &state.records {
            let _ = api.call(
                "DELETE",
                &format!("/domains/{}/records/{id}", state.zone),
                None,
            );
        }
    }
    match api.call("DELETE", &format!("/droplets/{}", state.droplet_id), None) {
        Ok(_) | Err(Error::NotFound(_)) => {}
        Err(e) => return Err(e),
    }
    hub.store.put_setting("digitalocean", "")?;
    crate::frontdoor::delete_secret(hub, "digitalocean_api_token")?;
    crate::frontdoor::delete_secret(hub, "cloudflare_dns_token")?;
    Ok(())
}

/// The server's address and cost, for the console.
pub fn summary(hub: &Hub) -> Result<Value> {
    Ok(match state(hub)? {
        Some(s) => {
            json!({"droplet_id": s.droplet_id, "ip": s.ip, "region": s.region, "dns": s.dns})
        }
        None => Value::Null,
    })
}

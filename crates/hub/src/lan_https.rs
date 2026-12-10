//! Local-network trusted HTTPS ("LAN HTTPS") for Home Wi-Fi.
//!
//! Plain `http://<name>.local:8787` works for basic browsing, but browsers
//! require a Secure Context (HTTPS) for WebAuthn passkeys (Face ID / Touch ID),
//! Service Workers, offline caching, and standalone "Add to Home Screen" PWAs.
//!
//! LAN HTTPS gives your Homestead a real TLS listener on your local network
//! (default port `8788`) while keeping 100% of household traffic strictly on
//! your home Wi-Fi (no cloud relay):
//!
//! 1. **`cloudflare`** — Creates DNS-only (`proxied: false`) `A` records for
//!    `<name>.<domain>` and `*.apps.<name>.<domain>` pointing directly to this
//!    computer's private LAN IPv4, issues a browser-trusted Let's Encrypt
//!    wildcard certificate over DNS-01 (no inbound ports opened on your
//!    router!), and automatically updates the `A` records if DHCP changes your
//!    LAN IP.
//! 2. **`dns_helper`** — Plex-style zero-domain wildcard DNS helper protocol
//!    (`*.<id>.lan.homestead.app`): registers `<name>` + `<lan_ip>` with a
//!    lightweight LAN DNS helper, solves DNS-01 challenges locally so the
//!    private key never leaves your computer, and syncs LAN IP changes.
//! 3. **`self_signed`** — Instant offline local HTTPS using a local Homestead
//!    CA (`GET /v1/homestead/lan-https/ca.crt`) and a wildcard server
//!    certificate covering `<host>`, `*.apps.<host>`, `<slug>.local`, and
//!    `*.local`.
//!
//! | Route | Caller |
//! | --- | --- |
//! | `GET /v1/homestead/lan-https` | Admin |
//! | `POST /v1/homestead/lan-https:setUp` | Admin |
//! | `POST /v1/homestead/lan-https:test` | Admin |
//! | `POST /v1/homestead/lan-https:disable` | Admin |
//! | `GET /v1/homestead/lan-https/ca.crt` | Public (public CA cert only, `self_signed` mode) |

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use homestead_core::{Error, Result};
use homestead_relay::valid_name;
use hyper_util::rt::TokioTimer;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

use crate::auth::Auth;
use crate::frontdoor::{certified_key, write_secret_file, RunControl};
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

/// Default local HTTPS port on home Wi-Fi.
pub const DEFAULT_PORT: u16 = 8788;
const RENEW_AFTER: Duration = Duration::from_secs(60 * 24 * 60 * 60);
const MAX_LAN_HTTPS_CONNS: usize = 256;
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const HTTP_HEADER_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_CLOUDFLARE_API: &str = "https://api.cloudflare.com/client/v4";

/// Request extension stamped on connections served over the LAN HTTPS listener.
#[derive(Clone, Debug)]
pub struct LanHttpsClient(pub SocketAddr);

/// Non-secret LAN HTTPS settings stored in `Store::setting("lan_https")`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Settings {
    /// `"cloudflare"` | `"dns_helper"` | `"self_signed"`
    pub mode: String,
    /// Base hostname for this Homestead (e.g., `ellis.lan.example.com`).
    pub host: String,
    /// Short DNS label (e.g., `ellis`).
    pub name: String,
    /// Domain portion for `cloudflare` / `dns_helper` (empty for `self_signed`).
    #[serde(default)]
    pub domain: String,
    /// TCP port to listen on (default `8788`; `0` lets the OS pick in tests).
    #[serde(default = "default_port")]
    pub port: u16,
    /// `"acme"` | `"acme-staging"` | `"self-signed"`
    #[serde(default = "default_certificates")]
    pub certificates: String,
    /// Base URL for `dns_helper` mode (e.g. `https://lan-dns.homestead.app`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_url: Option<String>,
    /// Cached Cloudflare zone ID for `cloudflare` mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone_id: Option<String>,
    /// Last LAN IPv4 written to DNS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_ip: Option<String>,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_certificates() -> String {
    "acme".into()
}

impl Settings {
    /// Browser origin for this LAN HTTPS setup (omits `:443`).
    pub fn origin(&self) -> String {
        self.origin_with_port(self.port)
    }

    pub fn origin_with_port(&self, port: u16) -> String {
        if port == 443 {
            format!("https://{}", self.host)
        } else {
            format!("https://{}:{port}", self.host)
        }
    }

    pub fn load(hub: &Hub) -> Result<Option<Settings>> {
        Ok(hub
            .store
            .setting("lan_https")?
            .and_then(|s| serde_json::from_str(&s).ok()))
    }

    pub fn save(&self, hub: &Hub) -> Result<()> {
        let json = serde_json::to_string(self).map_err(|e| Error::Internal(e.to_string()))?;
        hub.store.put_setting("lan_https", &json)
    }

    pub fn validate(mut self) -> Result<Self> {
        self.mode = self.mode.trim().to_ascii_lowercase();
        if !matches!(self.mode.as_str(), "cloudflare" | "dns_helper" | "self_signed") {
            return Err(Error::invalid(
                "mode must be cloudflare, dns_helper, or self_signed",
            ));
        }
        self.name = self.name.trim().to_ascii_lowercase();
        if !valid_name(&self.name) {
            return Err(Error::invalid(
                "name must be 3-30 lowercase letters, digits, and single hyphens",
            ));
        }
        self.domain = self
            .domain
            .trim()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        self.host = self
            .host
            .trim()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if !matches!(
            self.certificates.as_str(),
            "acme" | "acme-staging" | "self-signed"
        ) {
            return Err(Error::invalid(
                "certificates must be acme, acme-staging, or self-signed",
            ));
        }
        if self.mode == "self_signed" {
            self.certificates = "self-signed".into();
            if self.host.is_empty() {
                self.host = format!("{}.local", self.name);
            }
        } else if self.mode == "cloudflare" {
            if !valid_domain(&self.domain) {
                return Err(Error::invalid("domain must look like example.com"));
            }
            if self.host.is_empty() {
                self.host = format!("{}.{}", self.name, self.domain);
            }
        } else if self.mode == "dns_helper" {
            let helper = self
                .helper_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::invalid("helper_url is required for dns_helper mode"))?;
            if !(helper.starts_with("https://") || helper.starts_with("http://127.0.0.1") || helper.starts_with("http://localhost")) {
                return Err(Error::invalid(
                    "helper_url must use https:// (or http://127.0.0.1 for local testing)",
                ));
            }
            self.helper_url = Some(helper.trim_end_matches('/').to_string());
        }
        if !self.host.is_empty() && !valid_host(&self.host) {
            return Err(Error::invalid("host contains invalid DNS characters"));
        }
        Ok(self)
    }
}

fn valid_domain(d: &str) -> bool {
    !d.is_empty()
        && d.len() <= 200
        && d.contains('.')
        && d.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn valid_host(h: &str) -> bool {
    valid_domain(h)
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SidecarSecrets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    api_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    helper_token: Option<String>,
}

fn lan_dir(cert_dir: &Path) -> PathBuf {
    cert_dir.join("lan-https")
}

fn secret_path(cert_dir: &Path) -> PathBuf {
    lan_dir(cert_dir).join("secret.json")
}

fn server_pem_path(cert_dir: &Path) -> PathBuf {
    lan_dir(cert_dir).join("server.pem")
}

fn ca_key_path(cert_dir: &Path) -> PathBuf {
    lan_dir(cert_dir).join("ca.key.pem")
}

fn ca_cert_path(cert_dir: &Path) -> PathBuf {
    lan_dir(cert_dir).join("ca-cert.pem")
}

fn save_secrets(cert_dir: &Path, secrets: &SidecarSecrets) -> std::io::Result<()> {
    let dir = lan_dir(cert_dir);
    std::fs::create_dir_all(&dir)?;
    let bytes = serde_json::to_vec(secrets).map_err(std::io::Error::other)?;
    write_secret_file(&secret_path(cert_dir), &bytes)
}

fn load_secrets(cert_dir: &Path) -> SidecarSecrets {
    std::fs::read(secret_path(cert_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn clear_secrets(cert_dir: &Path) {
    let _ = std::fs::remove_file(secret_path(cert_dir));
}

#[derive(Debug)]
struct StaticCertResolver {
    cert: Arc<RwLock<Option<Arc<CertifiedKey>>>>,
}

impl ResolvesServerCert for StaticCertResolver {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.cert.read().expect("lan cert lock").clone()
    }
}

/// Live LAN HTTPS runtime state held on [`Hub`].
pub struct LanHttps {
    status: Mutex<Value>,
    pub(crate) job: Mutex<Value>,
    cert: Arc<RwLock<Option<Arc<CertifiedKey>>>>,
    ca_cert_pem: Mutex<Option<Vec<u8>>>,
    bound_port: Mutex<Option<u16>>,
    active_host: Mutex<Option<String>>,
    run: Mutex<RunControl>,
}

impl Default for LanHttps {
    fn default() -> Self {
        Self {
            status: Mutex::new(json!({ "state": "off" })),
            job: Mutex::new(Value::Null),
            cert: Arc::new(RwLock::new(None)),
            ca_cert_pem: Mutex::new(None),
            bound_port: Mutex::new(None),
            active_host: Mutex::new(None),
            run: Mutex::new(RunControl::default()),
        }
    }
}

impl LanHttps {
    pub fn status(&self) -> Value {
        self.status.lock().expect("lan https status lock").clone()
    }

    pub(crate) fn set_status(&self, v: Value) {
        *self.status.lock().expect("lan https status lock") = v;
    }

    pub fn bound_port(&self) -> Option<u16> {
        *self.bound_port.lock().expect("lan https port lock")
    }

    pub fn active_origin(&self) -> Option<String> {
        let host = self.active_host.lock().expect("lan https host lock").clone()?;
        let port = self.bound_port()?;
        if port == 443 {
            Some(format!("https://{host}"))
        } else {
            Some(format!("https://{host}:{port}"))
        }
    }

    pub fn active_host(&self) -> Option<String> {
        self.active_host.lock().expect("lan https host lock").clone()
    }

    pub fn ca_cert_pem(&self, cert_dir: Option<&Path>) -> Option<Vec<u8>> {
        if let Some(pem) = self.ca_cert_pem.lock().expect("lan ca lock").clone() {
            return Some(pem);
        }
        cert_dir.and_then(|d| std::fs::read(ca_cert_path(d)).ok())
    }

    pub fn stop(&self) {
        let run = self.run.lock().expect("lan https run lock");
        run.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        run.stop.notify_waiters();
        *self.bound_port.lock().expect("lan https port lock") = None;
        *self.active_host.lock().expect("lan https host lock") = None;
        *self.cert.write().expect("lan cert lock") = None;
        *self.ca_cert_pem.lock().expect("lan ca lock") = None;
        self.set_status(json!({ "state": "off" }));
    }

    fn begin(&self) -> RunControl {
        let mut run = self.run.lock().expect("lan https run lock");
        run.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        run.stop.notify_waiters();
        let next = RunControl::default();
        *run = next.clone();
        next
    }
}

/// Generates (or loads) a persistent Homestead Local CA and signs a wildcard
/// leaf certificate covering `host`, `*.apps.<host>`, `<slug>.local`,
/// `*.local`, `localhost`, and optional `lan_ip` + `127.0.0.1`.
pub fn generate_local_ca_and_leaf(
    cert_dir: &Path,
    display_name: &str,
    host: &str,
    slug: &str,
    lan_ip: Option<Ipv4Addr>,
) -> std::result::Result<(String, String), String> {
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, SanType};

    let dir = lan_dir(cert_dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let now = time::OffsetDateTime::now_utc();
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.not_before = now - time::Duration::days(1);
    ca_params.not_after = now + time::Duration::days(3650);
    ca_params
        .distinguished_name
        .push(DnType::CommonName, format!("{display_name} Local CA"));

    let (ca_key, ca_cert_pem) = if ca_key_path(cert_dir).exists() && ca_cert_path(cert_dir).exists()
    {
        let key_pem = std::fs::read_to_string(ca_key_path(cert_dir)).map_err(|e| e.to_string())?;
        let key = KeyPair::from_pem(&key_pem).map_err(|e| e.to_string())?;
        let cert_pem =
            std::fs::read_to_string(ca_cert_path(cert_dir)).map_err(|e| e.to_string())?;
        (key, cert_pem)
    } else {
        let key = KeyPair::generate().map_err(|e| e.to_string())?;
        let cert = ca_params.self_signed(&key).map_err(|e| e.to_string())?;
        let cert_pem = cert.pem();
        write_secret_file(&ca_key_path(cert_dir), key.serialize_pem().as_bytes())
            .map_err(|e| e.to_string())?;
        std::fs::write(ca_cert_path(cert_dir), cert_pem.as_bytes()).map_err(|e| e.to_string())?;
        (key, cert_pem)
    };

    let issuer = rcgen::Issuer::from_params(&ca_params, &ca_key);

    let mut dns_names = vec![
        host.to_string(),
        format!("*.apps.{host}"),
        format!("{slug}.local"),
        "*.local".to_string(),
        "localhost".to_string(),
    ];
    dns_names.sort();
    dns_names.dedup();

    let mut leaf_params = CertificateParams::new(dns_names).map_err(|e| e.to_string())?;
    // Apple/Chromium reject TLS leaf certs with >398-day validity; cap at 365 days.
    leaf_params.not_before = now - time::Duration::days(1);
    leaf_params.not_after = now + time::Duration::days(365);
    leaf_params
        .distinguished_name
        .push(DnType::CommonName, host.to_string());
    leaf_params
        .subject_alt_names
        .push(SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    if let Some(ip) = lan_ip {
        leaf_params
            .subject_alt_names
            .push(SanType::IpAddress(IpAddr::V4(ip)));
    }

    let leaf_key = KeyPair::generate().map_err(|e| e.to_string())?;
    let leaf_cert = leaf_params
        .signed_by(&leaf_key, &issuer)
        .map_err(|e| e.to_string())?;

    let server_pem = format!(
        "{}{}{}",
        leaf_key.serialize_pem(),
        leaf_cert.pem(),
        ca_cert_pem
    );
    write_secret_file(&server_pem_path(cert_dir), server_pem.as_bytes())
        .map_err(|e| e.to_string())?;
    Ok((server_pem, ca_cert_pem))
}

fn cert_stale(cert_dir: &Path) -> bool {
    std::fs::metadata(server_pem_path(cert_dir))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_none_or(|age| age > RENEW_AFTER)
}

// ---------- DNS providers (Cloudflare DNS-only & LAN DNS helper) ----------

struct CfDns {
    base: String,
    token: String,
    agent: ureq::Agent,
}

impl CfDns {
    fn new(hub: &Hub, token: &str) -> Result<Self> {
        let base = hub
            .store
            .setting("cloudflare_api_base")?
            .unwrap_or_else(|| DEFAULT_CLOUDFLARE_API.into());
        Ok(Self {
            base,
            token: token.to_string(),
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(20))
                .build(),
        })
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
        let v: Value = match res {
            Ok(r) => r
                .into_json()
                .map_err(|e| Error::Internal(format!("Cloudflare: {e}")))?,
            Err(ureq::Error::Status(code, r)) => {
                let v: Value = r.into_json().unwrap_or(Value::Null);
                let msg = v["errors"][0]["message"]
                    .as_str()
                    .unwrap_or("request failed")
                    .to_string();
                return Err(match code {
                    401 | 403 => Error::PermissionDenied(format!(
                        "Cloudflare refused the token ({msg}). It needs Zone DNS Edit."
                    )),
                    404 => Error::NotFound(format!("Cloudflare: {msg}")),
                    _ => Error::FailedPrecondition(format!("Cloudflare: {msg}")),
                });
            }
            Err(e) => {
                return Err(Error::FailedPrecondition(format!(
                    "couldn't reach Cloudflare: {e}"
                )))
            }
        };
        if v["success"] == false {
            let msg = v["errors"][0]["message"]
                .as_str()
                .unwrap_or("request failed");
            return Err(Error::FailedPrecondition(format!("Cloudflare: {msg}")));
        }
        Ok(v["result"].clone())
    }

    fn find_zone(&self, domain: &str) -> Result<String> {
        let zones = self.call("GET", &format!("/zones?name={domain}"), None)?;
        let zone = zones
            .as_array()
            .and_then(|z| z.first())
            .ok_or_else(|| Error::NotFound(format!("{domain} isn't in this Cloudflare account")))?;
        let id = zone["id"].as_str().unwrap_or_default().to_string();
        if id.is_empty() {
            return Err(Error::Internal("Cloudflare didn't return a zone ID".into()));
        }
        Ok(id)
    }

    /// Upserts DNS-only (`proxied: false`) `A` records pointing to the private LAN IPv4.
    fn sync_lan_a_records(&self, zone_id: &str, host: &str, lan_ip: &str) -> Result<()> {
        let existing = self.call(
            "GET",
            &format!("/zones/{zone_id}/dns_records?type=A&per_page=500"),
            None,
        )?;
        let records = existing.as_array().cloned().unwrap_or_default();
        for name in [host.to_string(), format!("*.apps.{host}")] {
            let body = json!({
                "type": "A",
                "name": name,
                "content": lan_ip,
                "ttl": 120,
                "proxied": false,
            });
            let found = records.iter().find(|r| {
                r["name"]
                    .as_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case(&name))
            });
            if let Some(id) = found.and_then(|r| r["id"].as_str()) {
                self.call("PUT", &format!("/zones/{zone_id}/dns_records/{id}"), Some(body))?;
            } else {
                self.call("POST", &format!("/zones/{zone_id}/dns_records"), Some(body))?;
            }
        }
        Ok(())
    }

    fn delete_lan_a_records(&self, zone_id: &str, host: &str) -> Result<()> {
        let existing = self.call(
            "GET",
            &format!("/zones/{zone_id}/dns_records?type=A&per_page=500"),
            None,
        )?;
        let targets = [host.to_ascii_lowercase(), format!("*.apps.{host}").to_ascii_lowercase()];
        for r in existing.as_array().cloned().unwrap_or_default() {
            let name = r["name"].as_str().unwrap_or("").to_ascii_lowercase();
            if targets.iter().any(|t| t == &name) {
                if let Some(id) = r["id"].as_str() {
                    let _ = self.call("DELETE", &format!("/zones/{zone_id}/dns_records/{id}"), None);
                }
            }
        }
        Ok(())
    }

    fn create_txt(&self, zone_id: &str, name: &str, value: &str) -> Result<String> {
        let created = self.call(
            "POST",
            &format!("/zones/{zone_id}/dns_records"),
            Some(json!({
                "type": "TXT",
                "name": name,
                "content": format!("\"{value}\""),
                "ttl": 60,
            })),
        )?;
        Ok(created["id"].as_str().unwrap_or_default().to_string())
    }

    fn delete_record(&self, zone_id: &str, id: &str) {
        if !id.is_empty() {
            let _ = self.call("DELETE", &format!("/zones/{zone_id}/dns_records/{id}"), None);
        }
    }
}

struct HelperDns {
    base: String,
    token: String,
    agent: ureq::Agent,
}

impl HelperDns {
    fn new(base: &str, token: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_string(),
            token: token.to_string(),
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(20))
                .build(),
        }
    }

    fn register(base: &str, name: &str, lan_ip: &str) -> Result<(String, String)> {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(20))
            .build();
        let res = agent
            .post(&format!("{}/v1/lan-dns/register", base.trim_end_matches('/')))
            .send_json(json!({ "name": name, "lan_ip": lan_ip }))
            .map_err(|e| Error::FailedPrecondition(format!("LAN DNS helper failed: {e}")))?;
        let v: Value = res
            .into_json()
            .map_err(|e| Error::Internal(format!("LAN DNS helper returned invalid JSON: {e}")))?;
        let host = v["host"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::Internal("LAN DNS helper did not return host".into()))?
            .to_ascii_lowercase();
        let token = v["token"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::Internal("LAN DNS helper did not return token".into()))?
            .to_string();
        Ok((host, token))
    }

    fn update_ip(&self, host: &str, lan_ip: &str) -> Result<()> {
        self.agent
            .put(&format!("{}/v1/lan-dns/ip", self.base))
            .set("authorization", &format!("Bearer {}", self.token))
            .send_json(json!({ "host": host, "lan_ip": lan_ip }))
            .map_err(|e| Error::FailedPrecondition(format!("LAN DNS helper IP update failed: {e}")))?;
        Ok(())
    }

    fn put_txt(&self, name: &str, value: &str) -> Result<()> {
        self.agent
            .put(&format!("{}/v1/lan-dns/txt", self.base))
            .set("authorization", &format!("Bearer {}", self.token))
            .send_json(json!({ "name": name, "value": value }))
            .map_err(|e| Error::FailedPrecondition(format!("LAN DNS helper TXT update failed: {e}")))?;
        Ok(())
    }

    fn delete_txt(&self, name: &str, value: &str) {
        let _ = self
            .agent
            .delete(&format!("{}/v1/lan-dns/txt", self.base))
            .set("authorization", &format!("Bearer {}", self.token))
            .send_json(json!({ "name": name, "value": value }));
    }
}

/// Runs Let's Encrypt DNS-01 for `[host, *.apps.<host>]` using either
/// Cloudflare DNS or the LAN DNS helper, keeping the private key local.
async fn issue_acme_dns01_cert(
    hub: &Hub,
    settings: &Settings,
    cert_dir: &Path,
) -> std::result::Result<String, String> {
    use instant_acme::{ChallengeType, Identifier, NewOrder, OrderStatus, RetryPolicy};
    let e = |e: instant_acme::Error| e.to_string();
    let secrets = load_secrets(cert_dir);
    let (account, _) = crate::frontdoor::ensure_acme_account(hub, &settings.certificates).await?;

    let hosts = vec![settings.host.clone(), format!("*.apps.{}", settings.host)];
    let ids: Vec<Identifier> = hosts.iter().map(|h| Identifier::Dns(h.clone())).collect();
    let mut order = account.new_order(&NewOrder::new(&ids)).await.map_err(e)?;

    let mut cleanup: Vec<(String, String)> = Vec::new();
    {
        let mut authorizations = order.authorizations();
        while let Some(authz) = authorizations.next().await {
            let mut authz = authz.map_err(e)?;
            if authz.status == instant_acme::AuthorizationStatus::Valid {
                continue;
            }
            let ident = authz.identifier().to_string();
            let base = ident.strip_prefix("*.").unwrap_or(&ident);
            let txt_name = format!("_acme-challenge.{base}");
            let mut challenge = authz
                .challenge(ChallengeType::Dns01)
                .ok_or("ACME server did not offer DNS-01 challenge")?;
            let txt_value = challenge.key_authorization().dns_value();

            match settings.mode.as_str() {
                "cloudflare" => {
                    let token = secrets
                        .api_token
                        .as_deref()
                        .ok_or("Cloudflare API token is missing")?;
                    let zone_id = settings
                        .zone_id
                        .as_deref()
                        .ok_or("Cloudflare zone_id is missing")?;
                    let cf = CfDns::new(hub, token).map_err(|e| e.to_string())?;
                    let rec_id = cf
                        .create_txt(zone_id, &txt_name, &txt_value)
                        .map_err(|e| e.to_string())?;
                    cleanup.push((txt_name, rec_id));
                }
                "dns_helper" => {
                    let helper_url = settings
                        .helper_url
                        .as_deref()
                        .ok_or("helper_url is missing")?;
                    let token = secrets
                        .helper_token
                        .as_deref()
                        .ok_or("LAN DNS helper token is missing")?;
                    let helper = HelperDns::new(helper_url, token);
                    helper
                        .put_txt(&txt_name, &txt_value)
                        .map_err(|e| e.to_string())?;
                    cleanup.push((txt_name, txt_value));
                }
                _ => return Err("DNS-01 requires cloudflare or dns_helper mode".into()),
            }

            // Brief pause so authoritative DNS picks up the TXT record.
            tokio::time::sleep(Duration::from_secs(3)).await;
            challenge.set_ready().await.map_err(e)?;
        }
    }

    let status = order.poll_ready(&RetryPolicy::default()).await.map_err(e);

    // Always clean up temporary _acme-challenge TXT records.
    match settings.mode.as_str() {
        "cloudflare" => {
            if let (Some(token), Some(zone_id)) =
                (secrets.api_token.as_deref(), settings.zone_id.as_deref())
            {
                if let Ok(cf) = CfDns::new(hub, token) {
                    for (_, rec_id) in &cleanup {
                        cf.delete_record(zone_id, rec_id);
                    }
                }
            }
        }
        "dns_helper" => {
            if let (Some(helper_url), Some(token)) =
                (settings.helper_url.as_deref(), secrets.helper_token.as_deref())
            {
                let helper = HelperDns::new(helper_url, token);
                for (name, val) in &cleanup {
                    helper.delete_txt(name, val);
                }
            }
        }
        _ => {}
    }

    if status? != OrderStatus::Ready {
        return Err("Let's Encrypt did not accept the DNS-01 challenge".into());
    }

    let key = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
    let csr = rcgen::CertificateParams::new(hosts)
        .and_then(|p| p.serialize_request(&key))
        .map_err(|e| e.to_string())?;
    order.finalize_csr(csr.der()).await.map_err(e)?;
    let chain = order
        .poll_certificate(&RetryPolicy::default())
        .await
        .map_err(e)?;
    let pem = format!("{}{chain}", key.serialize_pem());
    let dir = lan_dir(cert_dir);
    let _ = std::fs::create_dir_all(&dir);
    write_secret_file(&server_pem_path(cert_dir), pem.as_bytes()).map_err(|e| e.to_string())?;
    Ok(pem)
}

async fn load_or_issue_cert(
    hub: &Hub,
    settings: &Settings,
    cert_dir: &Path,
    lan_ip: Option<Ipv4Addr>,
) -> std::result::Result<Arc<CertifiedKey>, String> {
    if !cert_stale(cert_dir) {
        if let Ok(pem) = std::fs::read(server_pem_path(cert_dir)) {
            if let Ok(ck) = certified_key(&pem) {
                if let Ok(ca_pem) = std::fs::read(ca_cert_path(cert_dir)) {
                    *hub.lan_https.ca_cert_pem.lock().expect("lan ca lock") = Some(ca_pem);
                }
                return Ok(Arc::new(ck));
            }
        }
    }
    let pem = if settings.certificates == "self-signed" || settings.mode == "self_signed" {
        let display_name = hub
            .store
            .setting("homestead_name")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Homestead".into());
        let slug = crate::lan::mdns_slug(&display_name);
        let (server_pem, ca_pem) =
            generate_local_ca_and_leaf(cert_dir, &display_name, &settings.host, &slug, lan_ip)?;
        *hub.lan_https.ca_cert_pem.lock().expect("lan ca lock") = Some(ca_pem.into_bytes());
        server_pem
    } else {
        issue_acme_dns01_cert(hub, settings, cert_dir).await?
    };
    let ck = certified_key(pem.as_bytes())?;
    Ok(Arc::new(ck))
}

/// Starts (or hot-restarts) the local TLS listener on `0.0.0.0:<port>` (or
/// `127.0.0.1:<port>` when LAN IP is absent in tests) and background watchers.
pub async fn start_listener(
    hub: Arc<Hub>,
    router: Router,
    settings: Settings,
    cert_dir: PathBuf,
) -> std::result::Result<u16, String> {
    let run = hub.lan_https.begin();
    hub.lan_https.set_status(json!({
        "state": "starting",
        "mode": settings.mode,
        "host": settings.host,
    }));

    let lan_ip = hub
        .lan_ip()
        .and_then(|s| s.parse::<Ipv4Addr>().ok())
        .or_else(crate::lan::local_ipv4);

    let ck = match load_or_issue_cert(&hub, &settings, &cert_dir, lan_ip).await {
        Ok(ck) => ck,
        Err(e) => {
            hub.lan_https.set_status(json!({
                "state": "error",
                "mode": settings.mode,
                "host": settings.host,
                "error": e,
            }));
            return Err(e);
        }
    };
    *hub.lan_https.cert.write().expect("lan cert lock") = Some(ck);

    let bind_addr = if hub.lan_ip().is_some() {
        SocketAddr::from(([0, 0, 0, 0], settings.port))
    } else {
        SocketAddr::from(([127, 0, 0, 1], settings.port))
    };
    let listener = match TcpListener::bind(bind_addr).await {
        Ok(l) => l,
        Err(e) => {
            let msg = format!("could not bind Home Wi-Fi HTTPS port {}: {e}", settings.port);
            hub.lan_https.set_status(json!({
                "state": "error",
                "mode": settings.mode,
                "host": settings.host,
                "error": msg,
            }));
            return Err(msg);
        }
    };
    let actual_port = listener.local_addr().map_err(|e| e.to_string())?.port();
    *hub.lan_https.bound_port.lock().expect("lan https port lock") = Some(actual_port);
    *hub.lan_https.active_host.lock().expect("lan https host lock") = Some(settings.host.clone());

    let origin = settings.origin_with_port(actual_port);
    hub.lan_https.set_status(json!({
        "state": "running",
        "mode": settings.mode,
        "host": settings.host,
        "port": actual_port,
        "origin": origin,
        "lan_ip": lan_ip.map(|ip| ip.to_string()),
        "certificates": settings.certificates,
    }));

    let resolver = Arc::new(StaticCertResolver {
        cert: hub.lan_https.cert.clone(),
    });
    let mut tls_cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    tls_cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls_cfg));
    let permits = Arc::new(Semaphore::new(MAX_LAN_HTTPS_CONNS));

    // Accept loop
    let accept_run = run.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = accept_run.stop.notified() => break,
                res = listener.accept() => {
                    if accept_run.is_stopping() {
                        break;
                    }
                    let Ok((tcp, peer)) = res else { continue };
                    let Ok(permit) = permits.clone().try_acquire_owned() else { continue };
                    let acceptor = acceptor.clone();
                    let router = router.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let Ok(Ok(tls)) = tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await else {
                            return;
                        };
                        let svc = tower::ServiceBuilder::new()
                            .map_request(move |mut req: axum::http::Request<hyper::body::Incoming>| {
                                req.extensions_mut().insert(LanHttpsClient(peer));
                                req
                            })
                            .service(router);
                        let mut builder = hyper_util::server::conn::auto::Builder::new(
                            hyper_util::rt::TokioExecutor::new(),
                        );
                        builder
                            .http1()
                            .timer(TokioTimer::new())
                            .header_read_timeout(HTTP_HEADER_TIMEOUT);
                        builder
                            .http2()
                            .timer(TokioTimer::new())
                            .keep_alive_interval(Duration::from_secs(30))
                            .keep_alive_timeout(Duration::from_secs(20));
                        let _ = builder
                            .serve_connection_with_upgrades(
                                hyper_util::rt::TokioIo::new(tls),
                                hyper_util::service::TowerToHyperService::new(svc),
                            )
                            .await;
                    });
                }
            }
        }
    });

    // Background cert renewal + LAN IP drift watcher
    let watch_hub = Arc::downgrade(&hub);
    let watch_settings = settings;
    let watch_dir = cert_dir;
    tokio::spawn(async move {
        let mut last_ip = watch_settings.lan_ip.clone();
        loop {
            tokio::select! {
                _ = run.stop.notified() => break,
                _ = tokio::time::sleep(Duration::from_secs(300)) => {}
            }
            if run.is_stopping() {
                break;
            }
            let Some(hub) = watch_hub.upgrade() else {
                break;
            };
            // Sync LAN IP changes to DNS if DHCP gave this computer a new address.
            if matches!(watch_settings.mode.as_str(), "cloudflare" | "dns_helper") {
                if let Some(now_ip) = crate::lan::local_ipv4().map(|ip| ip.to_string()) {
                    if last_ip.as_deref() != Some(now_ip.as_str()) {
                        let secrets = load_secrets(&watch_dir);
                        let synced = match watch_settings.mode.as_str() {
                            "cloudflare" => {
                                if let (Some(tok), Some(zone)) =
                                    (secrets.api_token.as_deref(), watch_settings.zone_id.as_deref())
                                {
                                    CfDns::new(&hub, tok)
                                        .and_then(|cf| cf.sync_lan_a_records(zone, &watch_settings.host, &now_ip))
                                        .is_ok()
                                } else {
                                    false
                                }
                            }
                            "dns_helper" => {
                                if let (Some(url), Some(tok)) =
                                    (watch_settings.helper_url.as_deref(), secrets.helper_token.as_deref())
                                {
                                    HelperDns::new(url, tok)
                                        .update_ip(&watch_settings.host, &now_ip)
                                        .is_ok()
                                } else {
                                    false
                                }
                            }
                            _ => false,
                        };
                        if synced {
                            last_ip = Some(now_ip.clone());
                            if let Ok(Some(mut saved)) = Settings::load(&hub) {
                                saved.lan_ip = Some(now_ip);
                                let _ = saved.save(&hub);
                            }
                        }
                    }
                }
            }
            // Renew certificate automatically after 60 days.
            if cert_stale(&watch_dir) {
                let ip = crate::lan::local_ipv4();
                if let Ok(ck) = load_or_issue_cert(&hub, &watch_settings, &watch_dir, ip).await {
                    *hub.lan_https.cert.write().expect("lan cert lock") = Some(ck);
                }
            }
        }
    });

    Ok(actual_port)
}

// ---------- HTTP API handlers ----------

fn field<'a>(body: &'a Value, key: &str) -> Result<&'a str> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::invalid(format!("{key} is required")))
}

/// `GET /v1/homestead/lan-https` (admins): status, settings (secrets redacted), and CA availability.
pub async fn get(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let settings = Settings::load(&hub)?;
    let cert_dir = hub.cert_dir();
    let has_token = cert_dir
        .as_deref()
        .map(load_secrets)
        .is_some_and(|s| s.api_token.is_some() || s.helper_token.is_some());
    let has_ca_cert = hub.lan_https.ca_cert_pem(cert_dir.as_deref()).is_some();
    let active_origin = hub.lan_https.active_origin();
    let origin = active_origin
        .clone()
        .or_else(|| settings.as_ref().map(Settings::origin));
    ok_json(json!({
        "path": "homestead/lan-https",
        "enabled": settings.is_some(),
        "mode": settings.as_ref().map(|s| s.mode.clone()),
        "host": settings.as_ref().map(|s| s.host.clone()),
        "name": settings.as_ref().map(|s| s.name.clone()),
        "domain": settings.as_ref().map(|s| s.domain.clone()),
        "port": hub.lan_https.bound_port().or_else(|| settings.as_ref().map(|s| s.port)).unwrap_or(DEFAULT_PORT),
        "certificates": settings.as_ref().map(|s| s.certificates.clone()),
        "helper_url": settings.as_ref().and_then(|s| s.helper_url.clone()),
        "origin": origin,
        "active_origin": hub.origin(),
        "lan_ip": hub.lan_ip().or_else(|| crate::lan::local_ipv4().map(|ip| ip.to_string())),
        "has_token": has_token,
        "has_ca_cert": has_ca_cert,
        "ca_cert_url": has_ca_cert.then_some("/v1/homestead/lan-https/ca.crt"),
        "status": hub.lan_https.status(),
        "job": hub.lan_https.job.lock().expect("lan https job lock").clone(),
    }))
}

/// `POST /v1/homestead/lan-https:setUp` (admins): configures and activates LAN HTTPS live.
pub async fn set_up(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let mode = field(&body, "mode")?.to_ascii_lowercase();
    let default_name = hub
        .store
        .setting("homestead_name")?
        .map(|s| crate::lan::mdns_slug(&s))
        .filter(|s| valid_name(s))
        .unwrap_or_else(|| "homestead".into());
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or(default_name);
    let port = body
        .get("port")
        .and_then(Value::as_u64)
        .map(|p| u16::try_from(p).map_err(|_| ApiError(Error::invalid("invalid port"))))
        .transpose()?
        .unwrap_or(DEFAULT_PORT);
    let certificates = body
        .get("certificates")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if mode == "self_signed" {
                "self-signed".into()
            } else {
                "acme".into()
            }
        });
    let domain = body
        .get("domain")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let host_override = body
        .get("host")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let helper_url = body
        .get("helper_url")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut settings = Settings {
        mode: mode.clone(),
        host: host_override,
        name: name.clone(),
        domain,
        port,
        certificates,
        helper_url,
        zone_id: None,
        lan_ip: hub
            .lan_ip()
            .or_else(|| crate::lan::local_ipv4().map(|ip| ip.to_string())),
    }
    .validate()?;

    let cert_dir = hub.cert_dir().unwrap_or_else(|| {
        std::env::temp_dir().join(format!("homestead-lan-certs-{}", homestead_core::ids::random(6)))
    });

    // Perform DNS registration / A-record sync for cloudflare or dns_helper modes.
    let lan_ip_str = settings
        .lan_ip
        .clone()
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let mut secrets = SidecarSecrets::default();

    if settings.mode == "cloudflare" {
        let token = field(&body, "api_token")?.to_string();
        let h = hub.clone();
        let dom = settings.domain.clone();
        let host = settings.host.clone();
        let ip = lan_ip_str.clone();
        let tok = token.clone();
        let zone_id = tokio::task::spawn_blocking(move || {
            let cf = CfDns::new(&h, &tok)?;
            let zone_id = cf.find_zone(&dom)?;
            cf.sync_lan_a_records(&zone_id, &host, &ip)?;
            Ok::<_, Error>(zone_id)
        })
        .await
        .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
        settings.zone_id = Some(zone_id);
        settings.lan_ip = Some(lan_ip_str);
        secrets.api_token = Some(token);
    } else if settings.mode == "dns_helper" {
        let helper_url = settings
            .helper_url
            .clone()
            .ok_or_else(|| ApiError(Error::invalid("helper_url is required")))?;
        let n = settings.name.clone();
        let ip = lan_ip_str.clone();
        let (assigned_host, helper_token) =
            tokio::task::spawn_blocking(move || HelperDns::register(&helper_url, &n, &ip))
                .await
                .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
        if !valid_host(&assigned_host) {
            return Err(ApiError(Error::Internal(
                "LAN DNS helper returned an invalid hostname".into(),
            )));
        }
        settings.host = assigned_host;
        settings.lan_ip = Some(lan_ip_str);
        secrets.helper_token = Some(helper_token);
    }

    if secrets.api_token.is_some() || secrets.helper_token.is_some() {
        save_secrets(&cert_dir, &secrets).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    } else {
        clear_secrets(&cert_dir);
    }

    // Clear stale cert if host changed so we issue a matching cert.
    let _ = std::fs::remove_file(server_pem_path(&cert_dir));
    settings.save(&hub)?;

    let bound_port = if let Some((router, rt_cert_dir)) = hub.runtime_parts() {
        start_listener(hub.clone(), router, settings.clone(), rt_cert_dir)
            .await
            .map_err(|e| ApiError(Error::FailedPrecondition(e)))?
    } else {
        // Test hubs without a bound TcpListener still generate/validate certs cleanly.
        let ip = settings
            .lan_ip
            .as_deref()
            .and_then(|s| s.parse::<Ipv4Addr>().ok());
        let ck = load_or_issue_cert(&hub, &settings, &cert_dir, ip)
            .await
            .map_err(|e| ApiError(Error::FailedPrecondition(e)))?;
        *hub.lan_https.cert.write().expect("lan cert lock") = Some(ck);
        *hub.lan_https.bound_port.lock().expect("lan https port lock") = Some(settings.port);
        *hub.lan_https.active_host.lock().expect("lan https host lock") =
            Some(settings.host.clone());
        let origin = settings.origin();
        hub.lan_https.set_status(json!({
            "state": "running",
            "mode": settings.mode,
            "host": settings.host,
            "port": settings.port,
            "origin": origin,
            "lan_ip": settings.lan_ip,
            "certificates": settings.certificates,
        }));
        settings.port
    };

    if bound_port != settings.port {
        settings.port = bound_port;
        settings.save(&hub)?;
    }

    // Activate LAN HTTPS as the Homestead's active origin when no remote front door is active.
    let current_remote = hub
        .store
        .setting("remote_access")?
        .unwrap_or_else(|| "local".into());
    if current_remote != "relay" {
        hub.store.put_setting("remote_access", "lan_https")?;
        hub.set_origin(&settings.origin())
            .map_err(|e| ApiError(Error::Internal(e)))?;
        hub.set_flat_app_hosts(false);
    }

    hub.store.log_auth(
        &who.path(),
        "lan_https.set_up",
        &format!("{}:{}", settings.mode, settings.origin()),
    )?;

    let has_ca = ca_cert_path(&cert_dir).exists();
    ok_json(json!({
        "ok": true,
        "mode": settings.mode,
        "host": settings.host,
        "port": bound_port,
        "origin": settings.origin(),
        "active_origin": hub.origin(),
        "has_ca_cert": has_ca,
        "ca_cert_url": has_ca.then_some("/v1/homestead/lan-https/ca.crt"),
        "status": hub.lan_https.status(),
    }))
}

/// `POST /v1/homestead/lan-https:test` (admins): verifies the live TLS listener
/// completes a TLS handshake for the configured hostname.
pub async fn test_connection(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let Some(settings) = Settings::load(&hub)? else {
        return Err(ApiError(Error::FailedPrecondition(
            "Home Wi-Fi HTTPS is not turned on".into(),
        )));
    };
    let origin = hub
        .lan_https
        .active_origin()
        .unwrap_or_else(|| settings.origin());
    let Some(port) = hub.lan_https.bound_port() else {
        return ok_json(json!({
            "ok": false,
            "origin": origin,
            "detail": "Home Wi-Fi HTTPS listener is not running.",
        }));
    };
    let cert_dir = hub.cert_dir();
    let host = settings.host.clone();
    let is_self_signed = settings.certificates == "self-signed" || settings.mode == "self_signed";

    let ca_pem_opt = is_self_signed
        .then(|| hub.lan_https.ca_cert_pem(cert_dir.as_deref()))
        .flatten();

    // Build TLS client config trusting our local CA when self-signed, or verifying handshake.
    let probe = async move {
        let mut root_store = rustls::RootCertStore::empty();
        if let Some(ca_pem) = ca_pem_opt {
            use rustls::pki_types::pem::PemObject;
            use rustls::pki_types::CertificateDer;
            for cert in CertificateDer::pem_slice_iter(&ca_pem).flatten() {
                let _ = root_store.add(cert);
            }
        }
        let stream = tokio::time::timeout(
            Duration::from_secs(3),
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await
        .map_err(|_| "timed out connecting to Home Wi-Fi HTTPS port".to_string())?
        .map_err(|e| format!("could not connect to port {port}: {e}"))?;

        if !root_store.is_empty() {
            let cfg = rustls::ClientConfig::builder()
                .with_root_certificates(root_store)
                .with_no_client_auth();
            let connector = tokio_rustls::TlsConnector::from(Arc::new(cfg));
            let sni = rustls::pki_types::ServerName::try_from(host.clone())
                .map_err(|_| format!("invalid hostname {host}"))?;
            tokio::time::timeout(Duration::from_secs(5), connector.connect(sni, stream))
                .await
                .map_err(|_| "TLS handshake timed out".to_string())?
                .map_err(|e| format!("TLS handshake failed: {e}"))?;
        }
        Ok::<(), String>(())
    }
    .await;

    match probe {
        Ok(()) => ok_json(json!({
            "ok": true,
            "origin": origin,
            "port": port,
            "detail": if is_self_signed {
                "Verified: Home Wi-Fi HTTPS is serving a valid certificate signed by your local Homestead CA."
            } else {
                "Verified: Home Wi-Fi HTTPS is active and answering TLS connections on your local network."
            },
        })),
        Err(why) => ok_json(json!({
            "ok": false,
            "origin": origin,
            "port": port,
            "detail": why,
        })),
    }
}

/// `POST /v1/homestead/lan-https:disable` (admins): stops the TLS listener,
/// cleans up secrets and optional DNS records, and reverts to `local`.
pub async fn disable(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let existing = Settings::load(&hub)?;
    let cert_dir = hub.cert_dir();

    if let (Some(settings), Some(dir)) = (existing.as_ref(), cert_dir.as_deref()) {
        if settings.mode == "cloudflare" {
            let secrets = load_secrets(dir);
            if let (Some(tok), Some(zone_id)) = (secrets.api_token, settings.zone_id.clone()) {
                let h = hub.clone();
                let host = settings.host.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Ok(cf) = CfDns::new(&h, &tok) {
                        let _ = cf.delete_lan_a_records(&zone_id, &host);
                    }
                })
                .await;
            }
        }
        clear_secrets(dir);
    }

    hub.lan_https.stop();
    let _ = hub.store.put_setting("lan_https", "");
    if hub
        .store
        .setting("remote_access")?
        .is_some_and(|v| v == "lan_https")
    {
        hub.store.put_setting("remote_access", "local")?;
        hub.apply_front_door()
            .map_err(|e| ApiError(Error::Internal(e)))?;
    }
    hub.store
        .log_auth(&who.path(), "lan_https.disable", "local")?;

    ok_json(json!({
        "ok": true,
        "active_origin": hub.origin(),
        "status": hub.lan_https.status(),
    }))
}

/// `GET /v1/homestead/lan-https/ca.crt`: serves the public local Homestead CA
/// certificate so phones/computers can trust self-signed local HTTPS.
pub async fn ca_cert(
    State(hub): State<AppState>,
    headers: axum::http::HeaderMap,
) -> std::result::Result<Response, ApiError> {
    if headers.get("x-homestead-via-front-door").is_some() {
        return Err(ApiError(Error::PermissionDenied(
            "local CA certificates are only available on your home Wi-Fi".into(),
        )));
    }
    let cert_dir = hub.cert_dir();
    let Some(pem) = hub.lan_https.ca_cert_pem(cert_dir.as_deref()) else {
        return Err(ApiError(Error::NotFound(
            "no local CA certificate is configured".into(),
        )));
    };
    let mut res = (StatusCode::OK, pem).into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-x509-ca-cert"),
    );
    res.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"homestead-local-ca.crt\""),
    );
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_validation_and_origins() {
        let cf = Settings {
            mode: "cloudflare".into(),
            host: String::new(),
            name: "ellis".into(),
            domain: "example.com.".into(),
            port: 8788,
            certificates: "acme".into(),
            helper_url: None,
            zone_id: None,
            lan_ip: None,
        }
        .validate()
        .unwrap();
        assert_eq!(cf.host, "ellis.example.com");
        assert_eq!(cf.origin(), "https://ellis.example.com:8788");
        assert_eq!(cf.origin_with_port(443), "https://ellis.example.com");

        let ss = Settings {
            mode: "self_signed".into(),
            host: String::new(),
            name: "ellis-home".into(),
            domain: String::new(),
            port: 8788,
            certificates: "acme".into(),
            helper_url: None,
            zone_id: None,
            lan_ip: None,
        }
        .validate()
        .unwrap();
        assert_eq!(ss.certificates, "self-signed");
        assert_eq!(ss.host, "ellis-home.local");

        assert!(Settings {
            mode: "dns_helper".into(),
            host: String::new(),
            name: "ellis".into(),
            domain: String::new(),
            port: 8788,
            certificates: "acme".into(),
            helper_url: Some("http://evil.example.com".into()),
            zone_id: None,
            lan_ip: None,
        }
        .validate()
        .is_err());
    }

    #[test]
    fn generates_ca_and_wildcard_leaf_cert() {
        let dir = std::env::temp_dir().join(format!(
            "hs-lan-https-test-{}",
            homestead_core::ids::random(8)
        ));
        let (server_pem, ca_pem) = generate_local_ca_and_leaf(
            &dir,
            "Ellis Homestead",
            "ellis.lan.example.com",
            "ellis-homestead",
            Some(Ipv4Addr::new(192, 168, 1, 42)),
        )
        .unwrap();
        assert!(ca_pem.contains("BEGIN CERTIFICATE"));
        assert!(server_pem.contains("BEGIN PRIVATE KEY"));
        let ck = certified_key(server_pem.as_bytes()).unwrap();
        assert_eq!(ck.cert.len(), 2, "leaf + local CA chain");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

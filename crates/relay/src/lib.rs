//! The front door: a relay that lets people reach a Homestead from anywhere
//! without being able to read what passes through it.
//!
//! - The hub-facing port (default 7835) always speaks TLS with a persistent
//!   certificate whose SHA-256 fingerprint the hub pins, so nothing on the path
//!   can impersonate the relay or observe control traffic.
//! - A hub keeps one **control connection** open to the relay. It proves it
//!   holds the key for its name by signing a challenge, so a name can't be
//!   taken over, and receives a per-session secret for authenticating data
//!   connections.
//! - Browsers connect to the relay's **public TLS port** with a name like
//!   `ellis.front.example` (or `chores.apps.ellis.front.example`). The relay
//!   reads only the server name from the TLS ClientHello, asks the hub over
//!   the control connection to dial back a **data connection**, and splices
//!   the two. TLS ends at the hub, which holds the certificates, so the relay
//!   sees only encrypted bytes.
//! - The **plain HTTP port** is routed the same way by `Host`, so the hub can
//!   answer ACME HTTP-01 challenges for its own certificates and redirect
//!   everything else to HTTPS.
//!
//! The hub-facing protocol is newline-delimited JSON over TLS:
//!
//! ```text
//! hub → relay  {"hello": 1}
//! relay → hub  {"challenge": "…", "domain": "front.example"}
//! hub → relay  {"name": "ellis", "public_key": "<b64>", "signature": "<b64>"}
//! relay → hub  {"ok": true, "host": "ellis.front.example", "session_key": "<hex>"}   or {"error": "…"}
//! relay → hub  {"open": "<id>"}            per visitor; {"ping": 1} every 30 s
//! hub → relay  {"pong": 1}
//!
//! data connection, hub → relay: {"data": "<id>", "auth": "<hex>"}
//! relay → hub: {"client": "203.0.113.9:51000", "port": 443}, then raw bytes
//! ```
//!
//! The claim signature covers `homestead-relay-v1:{challenge}:{name}`.
//! The data `auth` tag is `sha256("homestead-relay-data-v1:{session_key}:{id}")`.

pub mod cli;

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, Notify, OwnedSemaphorePermit, Semaphore};
use tokio_rustls::TlsAcceptor;

/// Maximum length of a JSON control/data line on the hub port.
const MAX_LINE: usize = 4096;
/// Maximum bytes buffered while peeking ClientHello SNI or HTTP Host.
/// A single TLS record can be 5 + 16384 = 16389 bytes.
const MAX_FIRST_BYTES: usize = 20 * 1024;
const RATE_WINDOW: Duration = Duration::from_secs(60);

/// Names nobody can claim.
const RESERVED: &[&str] = &[
    "www",
    "relay",
    "api",
    "admin",
    "apps",
    "mail",
    "front",
    "door",
    "homestead",
    "status",
    "help",
    "support",
];

/// Timeouts and DoS limits for the relay.
#[derive(Debug, Clone)]
pub struct Limits {
    /// How long a visitor waits for the hub to dial back.
    pub dial_back: Duration,
    /// How long a visitor has to send its ClientHello or HTTP request head.
    pub first_bytes: Duration,
    /// Timeout for TLS handshake and JSON setup messages on the hub port.
    pub hub_handshake: Duration,
    /// Interval between control-channel pings.
    pub ping_every: Duration,
    /// Close a hub control link if no pong arrives within this window.
    pub pong_timeout: Duration,
    /// Visitors waiting on one hub at once.
    pub max_pending_per_hub: usize,
    /// Visitors from one source IP waiting on a hub at once.
    pub max_pending_per_ip: usize,
    /// Global cap on concurrent active visitor connections.
    pub max_active_connections: usize,
    /// Global cap on concurrent in-flight handshakes on the hub port.
    pub max_hub_handshakes: usize,
    /// Per-IP cap on concurrent in-flight handshakes on the hub port (prevents
    /// one source IP from starving `max_hub_handshakes` across a shared relay).
    pub max_hub_handshakes_per_ip: usize,
    /// New connections allowed from one source IP per minute on the hub port.
    pub max_hub_conns_per_ip_per_minute: usize,
    /// Maximum total claimed names in an open relay registry.
    pub max_registry_names: usize,
    /// Concurrent active visitor connections allowed from one source IP.
    pub max_conns_per_ip: usize,
    /// New public connections allowed from one source IP per minute.
    pub max_conns_per_ip_per_minute: usize,
    /// Failed handshakes on the hub port allowed from one IP per minute.
    pub max_hub_failures_per_ip_per_minute: usize,
    /// Close a spliced visitor/hub connection if neither side sends bytes for this long.
    pub idle_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            dial_back: Duration::from_secs(10),
            first_bytes: Duration::from_secs(10),
            hub_handshake: Duration::from_secs(10),
            ping_every: Duration::from_secs(30),
            pong_timeout: Duration::from_secs(90),
            max_pending_per_hub: 256,
            max_pending_per_ip: 32,
            max_active_connections: 1024,
            max_hub_handshakes: 64,
            max_hub_handshakes_per_ip: 16,
            max_hub_conns_per_ip_per_minute: 600,
            max_registry_names: 10_000,
            max_conns_per_ip: 64,
            max_conns_per_ip_per_minute: 300,
            max_hub_failures_per_ip_per_minute: 20,
            idle_timeout: Duration::from_secs(300),
        }
    }
}

pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Constant-time byte slice equality.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// SHA-256 fingerprint (64 lowercase hex characters) of a DER-encoded certificate.
pub fn cert_fingerprint(der: &[u8]) -> String {
    hex_lower(&Sha256::digest(der))
}

/// Normalizes a SHA-256 certificate fingerprint (accepting optional `sha256:`
/// prefix and `:` separators) into 64 lowercase hex characters.
pub fn normalize_fingerprint(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .unwrap_or(trimmed);
    let cleaned: String = rest
        .chars()
        .filter(|c| !matches!(c, ':' | ' ' | '\t' | '-'))
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if cleaned.len() == 64 && cleaned.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(cleaned)
    } else {
        None
    }
}

/// Authentication tag for a hub data connection claiming visitor `id`.
pub fn data_auth(session_key: &str, id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"homestead-relay-data-v1:");
    hasher.update(session_key.as_bytes());
    hasher.update(b":");
    hasher.update(id.as_bytes());
    hex_lower(&hasher.finalize())
}

/// What the hub signs to prove it holds the key for `name`.
pub fn signed_message(challenge: &str, name: &str) -> String {
    format!("homestead-relay-v1:{challenge}:{name}")
}

/// TLS client configuration for hubs connecting to a relay whose certificate
/// matches `expected_fingerprint` (SHA-256 hex of its DER leaf certificate).
pub fn hub_tls_config(expected_fingerprint: &str) -> Result<rustls::ClientConfig, String> {
    let expected = normalize_fingerprint(expected_fingerprint)
        .ok_or_else(|| "fingerprint must be a 64-character hex SHA-256 digest".to_string())?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinnedCertVerifier {
        expected: Some(expected),
        seen: None,
        provider: provider.clone(),
    });
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth())
}

/// TLS client configuration used once during automated provisioning to inspect
/// a newly created relay's certificate fingerprint while still verifying TLS
/// handshake signatures.
pub fn probe_tls_config(seen_fingerprint: Arc<Mutex<Option<String>>>) -> rustls::ClientConfig {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinnedCertVerifier {
        expected: None,
        seen: Some(seen_fingerprint),
        provider: provider.clone(),
    });
    rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth()
}

/// ServerName used by hubs when connecting to a relay over TLS.
pub fn relay_server_name() -> ServerName<'static> {
    ServerName::try_from("homestead-relay".to_string()).expect("valid server name")
}

#[derive(Debug)]
struct PinnedCertVerifier {
    expected: Option<String>,
    seen: Option<Arc<Mutex<Option<String>>>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let actual = cert_fingerprint(end_entity.as_ref());
        if let Some(seen) = &self.seen {
            *seen.lock().expect("fingerprint lock") = Some(actual.clone());
        }
        if let Some(expected) = &self.expected {
            if !ct_eq(actual.as_bytes(), expected.as_bytes()) {
                return Err(rustls::Error::InvalidCertificate(
                    rustls::CertificateError::Other(rustls::OtherError(Arc::new(
                        std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "relay TLS certificate fingerprint mismatch",
                        ),
                    ))),
                ));
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub fn valid_name(name: &str) -> bool {
    (3..=30).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !RESERVED.contains(&name)
}

/// Validates a single DNS label (e.g. an app or sandbox-preview label).
pub fn valid_dns_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Parsed one-paste connection string for a relay:
/// `homestead-relay://<host>:<port>?fp=<64-hex>[&domain=<domain>][&invite=<code>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayUri {
    pub relay: String,
    pub domain: String,
    pub fingerprint: String,
    pub invite_code: Option<String>,
}

/// Parses a one-paste relay connection string (`homestead-relay://...`).
pub fn parse_relay_uri(raw: &str) -> Option<RelayUri> {
    let rest = raw.trim().strip_prefix("homestead-relay://")?;
    let (addr_part, params_part) = rest
        .split_once('?')
        .or_else(|| rest.split_once('#'))?;
    let addr = addr_part.trim_end_matches('/');
    let (host, port_str) = addr.rsplit_once(':')?;
    if host.is_empty() || port_str.parse::<u16>().is_err() {
        return None;
    }
    let mut fp = None;
    let mut domain = None;
    let mut invite_code = None;
    for pair in params_part.split(['&', '#']) {
        if let Some((k, v)) = pair.split_once('=') {
            let val = percent_decode(v.trim());
            match k.trim() {
                "fp" | "fingerprint" => fp = normalize_fingerprint(&val),
                "domain" if !val.is_empty() => domain = Some(val.to_ascii_lowercase()),
                "invite" | "invite_code" if !val.is_empty() => invite_code = Some(val),
                _ => {}
            }
        }
    }
    Some(RelayUri {
        relay: addr.to_string(),
        domain: domain.unwrap_or_else(|| host.to_ascii_lowercase()),
        fingerprint: fp?,
        invite_code,
    })
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone)]
pub struct Config {
    /// The domain hubs get names under, such as `front.example`.
    pub domain: String,
    /// Where names and their keys are kept (JSON).
    pub registry: PathBuf,
    /// If set, only this public key (base64) may claim names: a relay made
    /// for one Homestead.
    pub owner_key: Option<String>,
    /// If set on a shared relay, claiming a brand-new name requires this code
    /// (already-registered names keep reconnecting with their Ed25519 key).
    pub invite_code: Option<String>,
    /// PEM file holding the relay's TLS key and certificate for the hub port.
    /// Defaults to `<registry>.tls.pem`.
    pub tls_cert: Option<PathBuf>,
    /// Timeouts and DoS protection limits.
    pub limits: Limits,
}

impl Config {
    pub fn simple(domain: impl Into<String>, registry: impl Into<PathBuf>) -> Self {
        Config {
            domain: domain.into(),
            registry: registry.into(),
            owner_key: None,
            invite_code: None,
            tls_cert: None,
            limits: Limits::default(),
        }
    }
}

/// Normalizes an IP address for rate-limiting (IPv6 is grouped by `/64` prefix).
fn rate_bucket_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => {
            let mut segs = v6.segments();
            segs[4] = 0;
            segs[5] = 0;
            segs[6] = 0;
            segs[7] = 0;
            IpAddr::V6(std::net::Ipv6Addr::from(segs))
        }
    }
}

#[derive(Default)]
struct RateLimiter {
    hits: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

impl RateLimiter {
    fn allow(&self, ip: IpAddr, max: usize, window: Duration) -> bool {
        if max == 0 {
            return false;
        }
        let key = rate_bucket_ip(ip);
        let mut map = self.hits.lock().expect("rate lock");
        if map.len() > 10_000 {
            map.retain(|_, q| q.back().is_some_and(|t| t.elapsed() < window));
        }
        let q = map.entry(key).or_default();
        while q.front().is_some_and(|t| t.elapsed() >= window) {
            q.pop_front();
        }
        if q.len() >= max {
            return false;
        }
        q.push_back(Instant::now());
        true
    }

    fn is_limited(&self, ip: IpAddr, max: usize, window: Duration) -> bool {
        if max == 0 {
            return true;
        }
        let key = rate_bucket_ip(ip);
        let mut map = self.hits.lock().expect("rate lock");
        let Some(q) = map.get_mut(&key) else {
            return false;
        };
        while q.front().is_some_and(|t| t.elapsed() >= window) {
            q.pop_front();
        }
        if q.is_empty() {
            map.remove(&key);
            return false;
        }
        q.len() >= max
    }

    fn record(&self, ip: IpAddr, window: Duration) {
        let key = rate_bucket_ip(ip);
        let mut map = self.hits.lock().expect("rate lock");
        if map.len() > 10_000 {
            map.retain(|_, q| q.back().is_some_and(|t| t.elapsed() < window));
        }
        let q = map.entry(key).or_default();
        while q.front().is_some_and(|t| t.elapsed() >= window) {
            q.pop_front();
        }
        q.push_back(Instant::now());
    }
}

struct IpGuard {
    counts: Arc<Mutex<HashMap<IpAddr, usize>>>,
    key: IpAddr,
}

impl IpGuard {
    fn try_acquire(counts: &Arc<Mutex<HashMap<IpAddr, usize>>>, ip: IpAddr, max: usize) -> Option<Self> {
        let key = rate_bucket_ip(ip);
        let mut map = counts.lock().expect("ip count lock");
        let count = map.entry(key).or_insert(0);
        if *count >= max {
            return None;
        }
        *count += 1;
        Some(IpGuard {
            counts: counts.clone(),
            key,
        })
    }
}

impl Drop for IpGuard {
    fn drop(&mut self) {
        let mut map = self.counts.lock().expect("ip count lock");
        if let Some(c) = map.get_mut(&self.key) {
            *c = c.saturating_sub(1);
            if *c == 0 {
                map.remove(&self.key);
            }
        }
    }
}

struct Pending {
    visitor: TcpStream,
    first: Vec<u8>,
    client: SocketAddr,
    port: u16,
    session_key: String,
    _active_permit: OwnedSemaphorePermit,
    _ip_guard: IpGuard,
}

struct HubLink {
    opens: mpsc::Sender<String>,
    session_key: String,
    replaced: Arc<Notify>,
}

#[derive(Default)]
struct Inner {
    /// Connected hubs by name.
    hubs: HashMap<String, HubLink>,
    /// Visitors waiting for their hub to dial back, by connection ID.
    pending: HashMap<String, (String, Pending)>,
}

/// A running relay. Cheap to clone.
#[derive(Clone)]
pub struct Relay {
    config: Arc<Config>,
    inner: Arc<Mutex<Inner>>,
    registry: Arc<Mutex<HashMap<String, String>>>,
    hub_tls: TlsAcceptor,
    fingerprint: Arc<String>,
    active_sem: Arc<Semaphore>,
    hub_handshake_sem: Arc<Semaphore>,
    ip_counts: Arc<Mutex<HashMap<IpAddr, usize>>>,
    hub_ip_counts: Arc<Mutex<HashMap<IpAddr, usize>>>,
    visitor_rates: Arc<RateLimiter>,
    hub_conn_rates: Arc<RateLimiter>,
    hub_fail_rates: Arc<RateLimiter>,
}

impl Relay {
    pub fn new(config: Config) -> std::io::Result<Relay> {
        let registry = match std::fs::read_to_string(&config.registry) {
            Ok(s) => serde_json::from_str(&s).map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("corrupt name registry {}: {e}", config.registry.display()),
                )
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => return Err(e),
        };
        let (chain, key, fingerprint) = load_or_create_tls_cert(&config)?;
        let tls_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| std::io::Error::other(e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        let active_sem = Arc::new(Semaphore::new(config.limits.max_active_connections.max(1)));
        let hub_handshake_sem = Arc::new(Semaphore::new(config.limits.max_hub_handshakes.max(1)));
        Ok(Relay {
            config: Arc::new(config),
            inner: Arc::default(),
            registry: Arc::new(Mutex::new(registry)),
            hub_tls: TlsAcceptor::from(Arc::new(tls_cfg)),
            fingerprint: Arc::new(fingerprint),
            active_sem,
            hub_handshake_sem,
            ip_counts: Arc::default(),
            hub_ip_counts: Arc::default(),
            visitor_rates: Arc::default(),
            hub_conn_rates: Arc::default(),
            hub_fail_rates: Arc::default(),
        })
    }

    /// SHA-256 fingerprint (64 lowercase hex chars) of the relay's hub-port TLS certificate.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// One-paste connection string (`homestead-relay://...`) for hubs joining this relay.
    pub fn connect_uri(&self, public_addr: &str) -> String {
        let mut uri = format!("homestead-relay://{public_addr}?fp={}", self.fingerprint);
        let host = public_addr.rsplit_once(':').map_or(public_addr, |(h, _)| h);
        if !host.eq_ignore_ascii_case(&self.config.domain) {
            uri.push_str(&format!("&domain={}", self.config.domain));
        }
        if let Some(code) = &self.config.invite_code {
            uri.push_str(&format!("&invite={code}"));
        }
        uri
    }

    /// Names of hubs connected now.
    pub fn connected(&self) -> Vec<String> {
        let mut v: Vec<_> = self
            .inner
            .lock()
            .expect("relay lock")
            .hubs
            .keys()
            .cloned()
            .collect();
        v.sort();
        v
    }

    /// Serves hubs (TLS control and data connections) on `listener`.
    pub async fn serve_hubs(self, listener: TcpListener) {
        loop {
            let Ok((stream, peer)) = listener.accept().await else {
                continue;
            };
            if self.hub_fail_rates.is_limited(
                peer.ip(),
                self.config.limits.max_hub_failures_per_ip_per_minute,
                RATE_WINDOW,
            ) {
                continue;
            }
            if !self.hub_conn_rates.allow(
                peer.ip(),
                self.config.limits.max_hub_conns_per_ip_per_minute,
                RATE_WINDOW,
            ) {
                continue;
            }
            let Some(ip_guard) = IpGuard::try_acquire(
                &self.hub_ip_counts,
                peer.ip(),
                self.config.limits.max_hub_handshakes_per_ip.max(1),
            ) else {
                continue;
            };
            let Ok(permit) = self.hub_handshake_sem.clone().try_acquire_owned() else {
                continue;
            };
            let relay = self.clone();
            tokio::spawn(async move {
                let _ = relay.hub_connection(stream, peer, permit, ip_guard).await;
            });
        }
    }

    /// Serves visitors' TLS connections on `listener` (port 443 in production).
    pub async fn serve_tls(self, listener: TcpListener) {
        self.serve_public(listener, 443).await
    }

    /// Serves visitors' plain HTTP on `listener` (port 80): ACME challenges
    /// and redirects, answered by the hub.
    pub async fn serve_http(self, listener: TcpListener) {
        self.serve_public(listener, 80).await
    }

    async fn serve_public(self, listener: TcpListener, port: u16) {
        loop {
            let Ok((stream, client)) = listener.accept().await else {
                continue;
            };
            if !self.visitor_rates.allow(
                client.ip(),
                self.config.limits.max_conns_per_ip_per_minute,
                RATE_WINDOW,
            ) {
                continue;
            }
            let Ok(active_permit) = self.active_sem.clone().try_acquire_owned() else {
                continue;
            };
            let Some(ip_guard) = IpGuard::try_acquire(
                &self.ip_counts,
                client.ip(),
                self.config.limits.max_conns_per_ip,
            ) else {
                continue;
            };
            let relay = self.clone();
            tokio::spawn(async move {
                let _ = relay
                    .visitor(stream, client, port, active_permit, ip_guard)
                    .await;
            });
        }
    }

    async fn visitor(
        &self,
        mut stream: TcpStream,
        client: SocketAddr,
        port: u16,
        active_permit: OwnedSemaphorePermit,
        ip_guard: IpGuard,
    ) -> std::io::Result<()> {
        let mut first = Vec::with_capacity(2048);
        let host = tokio::time::timeout(self.config.limits.first_bytes, async {
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).await?;
                if n == 0 {
                    return Ok::<_, std::io::Error>(None);
                }
                first.extend_from_slice(&buf[..n]);
                let found = if port == 443 {
                    sni(&first)
                } else {
                    http_host(&first)
                };
                match found {
                    Parsed::Host(h) => return Ok(Some(h)),
                    Parsed::Invalid => return Ok(None),
                    Parsed::NeedMore if first.len() > MAX_FIRST_BYTES => return Ok(None),
                    Parsed::NeedMore => {}
                }
            }
        })
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "slow visitor"))??;
        let Some(host) = host else { return Ok(()) };
        let Some(name) = self.name_for(&host) else {
            if port == 80 {
                let _ = tokio::time::timeout(
                    Duration::from_secs(5),
                    stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    ),
                )
                .await;
            }
            return Ok(());
        };
        let id = random_id();
        let client_bucket = rate_bucket_ip(client.ip());
        let opens = {
            let mut inner = self.inner.lock().expect("relay lock");
            let waiting_hub = inner.pending.values().filter(|(n, _)| n == &name).count();
            let waiting_ip = inner
                .pending
                .values()
                .filter(|(_, p)| rate_bucket_ip(p.client.ip()) == client_bucket)
                .count();
            match inner
                .hubs
                .get(&name)
                .map(|l| (l.opens.clone(), l.session_key.clone()))
            {
                Some((opens, session_key))
                    if waiting_hub < self.config.limits.max_pending_per_hub
                        && waiting_ip < self.config.limits.max_pending_per_ip =>
                {
                    inner.pending.insert(
                        id.clone(),
                        (
                            name.clone(),
                            Pending {
                                visitor: stream,
                                first,
                                client,
                                port,
                                session_key,
                                _active_permit: active_permit,
                                _ip_guard: ip_guard,
                            },
                        ),
                    );
                    Ok(opens)
                }
                Some(_) => return Ok(()),
                None => Err(stream),
            }
        };
        let opens = match opens {
            Ok(o) => o,
            Err(mut stream) => {
                if port == 80 {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(5),
                        stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-type: text/plain\r\nconnection: close\r\n\r\nThis Homestead isn't connected right now.\n"),
                    )
                    .await;
                }
                return Ok(());
            }
        };
        if opens.try_send(id.clone()).is_err() {
            self.inner.lock().expect("relay lock").pending.remove(&id);
            return Ok(());
        }
        // Drop the visitor if the hub doesn't dial back in time.
        let inner = self.inner.clone();
        let dial_back = self.config.limits.dial_back;
        tokio::spawn(async move {
            tokio::time::sleep(dial_back).await;
            inner.lock().expect("relay lock").pending.remove(&id);
        });
        Ok(())
    }

    /// Maps a validated host name to its Homestead name.
    /// Accepts `{name}.{domain}` and `{label}.apps.{name}.{domain}` only.
    pub fn name_for(&self, host: &str) -> Option<String> {
        if host.is_empty() || host.len() > 253 {
            return None;
        }
        // Strip an optional valid :port suffix.
        let bare = match host.split_once(':') {
            Some((h, port_str)) => {
                if port_str.is_empty() || port_str.parse::<u16>().is_err() {
                    return None;
                }
                h
            }
            None => host,
        };
        let bare = bare.strip_suffix('.').unwrap_or(bare);
        if bare.is_empty()
            || !bare
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        {
            return None;
        }
        let lower = bare.to_ascii_lowercase();
        let domain = self.config.domain.to_ascii_lowercase();
        let rest = lower.strip_suffix(&format!(".{domain}"))?;
        let labels: Vec<&str> = rest.split('.').collect();
        match labels.as_slice() {
            [name] if valid_name(name) => Some((*name).to_string()),
            [app, "apps", name] if valid_dns_label(app) && valid_name(name) => {
                Some((*name).to_string())
            }
            _ => None,
        }
    }

    async fn hub_connection(
        &self,
        stream: TcpStream,
        peer: SocketAddr,
        handshake_permit: OwnedSemaphorePermit,
        handshake_ip_guard: IpGuard,
    ) -> std::io::Result<()> {
        let _ = stream.set_nodelay(true);
        let hs = self.config.limits.hub_handshake;
        let tls = match tokio::time::timeout(hs, self.hub_tls.accept(stream)).await {
            Ok(Ok(s)) => s,
            _ => {
                self.hub_fail_rates.record(peer.ip(), RATE_WINDOW);
                return Ok(());
            }
        };
        let (read, mut write) = tokio::io::split(tls);
        let mut lines = BufReader::new(read);
        let first = match tokio::time::timeout(hs, read_line(&mut lines)).await {
            Ok(Ok(v)) => v,
            _ => {
                self.hub_fail_rates.record(peer.ip(), RATE_WINDOW);
                return Ok(());
            }
        };
        if let Some(id) = first.get("data").and_then(Value::as_str) {
            let auth = first.get("auth").and_then(Value::as_str).unwrap_or("");
            let pending = {
                let mut inner = self.inner.lock().expect("relay lock");
                let valid = inner
                    .pending
                    .get(id)
                    .is_some_and(|(_, p)| ct_eq(auth.as_bytes(), data_auth(&p.session_key, id).as_bytes()));
                if valid {
                    inner.pending.remove(id)
                } else {
                    None
                }
            };
            let Some((_, mut p)) = pending else {
                self.hub_fail_rates.record(peer.ip(), RATE_WINDOW);
                return Ok(());
            };
            drop(handshake_permit);
            drop(handshake_ip_guard);
            let header = json!({"client": p.client.to_string(), "port": p.port});
            tokio::time::timeout(hs, async {
                write.write_all(format!("{header}\n").as_bytes()).await?;
                write.write_all(&p.first).await?;
                let buffered = lines.buffer().to_vec();
                if !buffered.is_empty() {
                    p.visitor.write_all(&buffered).await?;
                }
                Ok::<_, std::io::Error>(())
            })
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "data write timeout"))??;
            let mut hub = lines.into_inner().unsplit(write);
            let _ = copy_bidirectional_idle(
                &mut p.visitor,
                &mut hub,
                self.config.limits.idle_timeout,
            )
            .await;
            return Ok(());
        }
        if first.get("hello").is_none() {
            self.hub_fail_rates.record(peer.ip(), RATE_WINDOW);
            return Ok(());
        }
        let challenge = random_id();
        tokio::time::timeout(
            hs,
            send(
                &mut write,
                &json!({"challenge": challenge, "domain": self.config.domain}),
            ),
        )
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "challenge timeout"))??;
        let claim = match tokio::time::timeout(hs, read_line(&mut lines)).await {
            Ok(Ok(v)) => v,
            _ => {
                self.hub_fail_rates.record(peer.ip(), RATE_WINDOW);
                return Ok(());
            }
        };
        let name = match self.check_claim(&challenge, &claim) {
            Ok(name) => name,
            Err(why) => {
                self.hub_fail_rates.record(peer.ip(), RATE_WINDOW);
                let _ = tokio::time::timeout(hs, send(&mut write, &json!({"error": why}))).await;
                return Ok(());
            }
        };
        let session_key = random_secret();
        let (tx, mut rx) = mpsc::channel::<String>(self.config.limits.max_pending_per_hub.max(1));
        let replaced = Arc::new(Notify::new());
        let (gone_tx, mut gone_rx) = oneshot::channel::<()>();
        {
            let mut inner = self.inner.lock().expect("relay lock");
            // A newer connection for the same name replaces the old one cleanly.
            if let Some(old) = inner.hubs.insert(
                name.clone(),
                HubLink {
                    opens: tx.clone(),
                    session_key: session_key.clone(),
                    replaced: replaced.clone(),
                },
            ) {
                old.replaced.notify_one();
            }
        }
        tokio::time::timeout(
            hs,
            send(
                &mut write,
                &json!({
                    "ok": true,
                    "host": format!("{name}.{}", self.config.domain),
                    "session_key": session_key,
                }),
            ),
        )
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "ok timeout"))??;
        drop(handshake_permit);
        drop(handshake_ip_guard);

        // Read pongs and track liveness; notice when the hub goes away.
        let last_pong = Arc::new(Mutex::new(Instant::now()));
        let pong_seen = last_pong.clone();
        let reader = tokio::spawn(async move {
            while let Ok(msg) = read_line(&mut lines).await {
                if msg.get("pong").is_some() {
                    *pong_seen.lock().expect("pong lock") = Instant::now();
                }
            }
            let _ = gone_tx.send(());
        });
        let mut ping = tokio::time::interval(self.config.limits.ping_every);
        // Consume the immediate first tick so we start pinging after `ping_every`.
        ping.tick().await;
        let pong_timeout = self.config.limits.pong_timeout;
        let result = loop {
            tokio::select! {
                id = rx.recv() => match id {
                    Some(id) => {
                        match tokio::time::timeout(hs, send(&mut write, &json!({"open": id}))).await {
                            Ok(Ok(())) => {}
                            Ok(Err(e)) => break Err(e),
                            Err(_) => break Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "open write timeout")),
                        }
                    }
                    None => break Ok(()),
                },
                _ = ping.tick() => {
                    if last_pong.lock().expect("pong lock").elapsed() > pong_timeout {
                        break Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "hub ping timeout"));
                    }
                    match tokio::time::timeout(hs, send(&mut write, &json!({"ping": 1}))).await {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => break Err(e),
                        Err(_) => break Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "ping write timeout")),
                    }
                },
                _ = replaced.notified() => break Ok(()),
                _ = &mut gone_rx => break Ok(()),
            }
        };
        reader.abort();
        let mut inner = self.inner.lock().expect("relay lock");
        if inner
            .hubs
            .get(&name)
            .is_some_and(|l| l.opens.same_channel(&tx))
        {
            inner.hubs.remove(&name);
        }
        result
    }

    fn check_claim(&self, challenge: &str, claim: &Value) -> Result<String, String> {
        let s = |k: &str| {
            claim
                .get(k)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{k} is required"))
        };
        let name = s("name")?.to_string();
        if !valid_name(&name) {
            return Err("names are 3-30 lowercase letters, digits and single hyphens".into());
        }
        let decode = |v: &str| {
            base64::engine::general_purpose::STANDARD
                .decode(v)
                .map_err(|_| "bad base64".to_string())
        };
        let key_bytes: [u8; 32] = decode(s("public_key")?)?
            .try_into()
            .map_err(|_| "bad public key")?;
        let sig_bytes: [u8; 64] = decode(s("signature")?)?
            .try_into()
            .map_err(|_| "bad signature")?;
        let key = VerifyingKey::from_bytes(&key_bytes).map_err(|_| "bad public key")?;
        key.verify(
            signed_message(challenge, &name).as_bytes(),
            &Signature::from_bytes(&sig_bytes),
        )
        .map_err(|_| "the signature doesn't match")?;
        let public = b64(&key_bytes);
        if self
            .config
            .owner_key
            .as_ref()
            .is_some_and(|owner| *owner != public)
        {
            return Err("this front door belongs to another Homestead".into());
        }
        let mut registry = self.registry.lock().expect("registry lock");
        match registry.get(&name) {
            Some(owner) if *owner != public => {
                return Err(format!("{name} belongs to another Homestead"))
            }
            Some(_) => {}
            None => {
                if let Some(expected) = &self.config.invite_code {
                    let provided = claim.get("invite_code").and_then(Value::as_str).unwrap_or("");
                    if !ct_eq(provided.as_bytes(), expected.as_bytes()) {
                        return Err(
                            "an invite code is required to claim a new name on this front door"
                                .into(),
                        );
                    }
                }
                if registry.len() >= self.config.limits.max_registry_names {
                    return Err("this front door is full and cannot accept new names".into());
                }
                registry.insert(name.clone(), public);
                let text = serde_json::to_string_pretty(&*registry).expect("json");
                atomic_write(&self.config.registry, text.as_bytes(), false)
                    .map_err(|e| format!("couldn't save the name: {e}"))?;
            }
        }
        Ok(name)
    }
}

fn atomic_write(path: &Path, bytes: &[u8], secret: bool) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = PathBuf::from(format!("{}.tmp.{}", path.display(), random_id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if secret {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = secret;
    let mut file = opts.open(&tmp)?;
    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    drop(file);
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn load_or_create_tls_cert(
    config: &Config,
) -> std::io::Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>, String)> {
    let explicit = config.tls_cert.is_some();
    let path = config
        .tls_cert
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("{}.tls.pem", config.registry.display())));
    let pem = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let ck = rcgen::generate_simple_self_signed(vec!["homestead-relay".to_string()])
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            let pem = format!("{}{}", ck.signing_key.serialize_pem(), ck.cert.pem()).into_bytes();
            let can_save = explicit
                || path
                    .parent()
                    .is_some_and(|p| p.as_os_str().is_empty() || p.exists());
            if can_save {
                atomic_write(&path, &pem, true)?;
            }
            pem
        }
        Err(e) => return Err(e),
    };
    let key = PrivateKeyDer::from_pem_slice(&pem)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<_, _>>()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    if chain.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "relay TLS file contains no certificate",
        ));
    }
    let fingerprint = cert_fingerprint(chain[0].as_ref());
    Ok((chain, key, fingerprint))
}

/// Copies bytes bidirectionally between `a` and `b`, closing both sides if
/// neither side transfers any bytes for `idle_timeout`.
async fn copy_bidirectional_idle<A, B>(
    a: &mut A,
    b: &mut B,
    idle_timeout: Duration,
) -> std::io::Result<()>
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    let (mut ar, mut aw) = tokio::io::split(a);
    let (mut br, mut bw) = tokio::io::split(b);
    let mut a_buf = [0u8; 16 * 1024];
    let mut b_buf = [0u8; 16 * 1024];
    let mut a_eof = false;
    let mut b_eof = false;
    while !(a_eof && b_eof) {
        let timer = tokio::time::sleep(idle_timeout);
        tokio::pin!(timer);
        tokio::select! {
            _ = &mut timer => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "relay connection idle timeout",
                ));
            }
            res = ar.read(&mut a_buf), if !a_eof => {
                let n = res?;
                if n == 0 {
                    a_eof = true;
                    let _ = bw.shutdown().await;
                } else {
                    tokio::time::timeout(idle_timeout, bw.write_all(&a_buf[..n]))
                        .await
                        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "write timeout"))??;
                }
            }
            res = br.read(&mut b_buf), if !b_eof => {
                let n = res?;
                if n == 0 {
                    b_eof = true;
                    let _ = aw.shutdown().await;
                } else {
                    tokio::time::timeout(idle_timeout, aw.write_all(&b_buf[..n]))
                        .await
                        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "write timeout"))??;
                }
            }
        }
    }
    Ok(())
}

async fn send(w: &mut (impl AsyncWrite + Unpin), v: &Value) -> std::io::Result<()> {
    w.write_all(format!("{v}\n").as_bytes()).await?;
    w.flush().await
}

/// Reads one JSON line, refusing long ones.
pub async fn read_line<R: AsyncRead + Unpin>(r: &mut BufReader<R>) -> std::io::Result<Value> {
    let mut line = Vec::new();
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        match buf.iter().position(|&b| b == b'\n') {
            Some(i) => {
                if line.len() + i > MAX_LINE {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "line too long",
                    ));
                }
                line.extend_from_slice(&buf[..i]);
                r.consume(i + 1);
                break;
            }
            None => {
                let n = buf.len();
                if line.len() + n > MAX_LINE {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "line too long",
                    ));
                }
                line.extend_from_slice(buf);
                r.consume(n);
            }
        }
    }
    serde_json::from_slice(&line)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

fn random_id() -> String {
    use rand::Rng;
    let bytes: [u8; 16] = rand::thread_rng().gen();
    hex_lower(&bytes)
}

fn random_secret() -> String {
    use rand::Rng;
    let bytes: [u8; 32] = rand::thread_rng().gen();
    hex_lower(&bytes)
}

#[derive(Debug, PartialEq)]
pub enum Parsed {
    Host(String),
    NeedMore,
    Invalid,
}

/// The server name from a TLS ClientHello, which is all the relay reads.
pub fn sni(data: &[u8]) -> Parsed {
    // TLS record: type 22 (handshake), version, length.
    if data.len() < 5 {
        return Parsed::NeedMore;
    }
    if data[0] != 22 {
        return Parsed::Invalid;
    }
    let record_len = u16::from_be_bytes([data[3], data[4]]) as usize;
    if data.len() < 5 + record_len {
        return Parsed::NeedMore;
    }
    let mut p = Reader {
        data: &data[5..5 + record_len],
        at: 0,
    };
    let mut parse = || -> Option<Option<String>> {
        if p.u8()? != 1 {
            return None; // not a ClientHello
        }
        let len = p.u24()?;
        let mut h = Reader {
            data: p.take(len)?,
            at: 0,
        };
        h.take(2 + 32)?; // version, random
        let sid = h.u8()? as usize;
        h.take(sid)?;
        let suites = h.u16()? as usize;
        h.take(suites)?;
        let comp = h.u8()? as usize;
        h.take(comp)?;
        if h.at == h.data.len() {
            return Some(None);
        }
        let ext_len = h.u16()? as usize;
        let mut e = Reader {
            data: h.take(ext_len)?,
            at: 0,
        };
        while e.at < e.data.len() {
            let kind = e.u16()?;
            let len = e.u16()? as usize;
            let body = e.take(len)?;
            if kind == 0 {
                let mut s = Reader { data: body, at: 0 };
                let list = s.u16()? as usize;
                let mut l = Reader {
                    data: s.take(list)?,
                    at: 0,
                };
                while l.at < l.data.len() {
                    let t = l.u8()?;
                    let n = l.u16()? as usize;
                    let name = l.take(n)?;
                    if t == 0 {
                        return Some(std::str::from_utf8(name).ok().map(str::to_string));
                    }
                }
            }
        }
        Some(None)
    };
    match parse() {
        Some(Some(host)) => Parsed::Host(host),
        _ => Parsed::Invalid,
    }
}

/// The `Host` header from an HTTP/1 request head.
/// Rejects malformed request lines, duplicate `Host` headers, or invalid host characters.
pub fn http_host(data: &[u8]) -> Parsed {
    let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if data.len() > 8192 {
            Parsed::Invalid
        } else {
            Parsed::NeedMore
        };
    };
    let Ok(head) = std::str::from_utf8(&data[..end]) else {
        return Parsed::Invalid;
    };
    let mut lines = head.split("\r\n");
    let Some(request_line) = lines.next() else {
        return Parsed::Invalid;
    };
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Parsed::Invalid;
    };
    if method.is_empty()
        || target.is_empty()
        || !matches!(version, "HTTP/1.0" | "HTTP/1.1")
    {
        return Parsed::Invalid;
    }
    let mut found: Option<String> = None;
    for l in lines {
        let Some((k, v)) = l.split_once(':') else {
            return Parsed::Invalid;
        };
        if k.trim().eq_ignore_ascii_case("host") {
            if found.is_some() {
                return Parsed::Invalid;
            }
            let val = v.trim();
            if val.is_empty()
                || !val
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
            {
                return Parsed::Invalid;
            }
            found = Some(val.to_string());
        }
    }
    found.map_or(Parsed::Invalid, Parsed::Host)
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let out = self.data.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(out)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_be_bytes([b[0], b[1]]))
    }
    fn u24(&mut self) -> Option<usize> {
        let b = self.take(3)?;
        Some(((b[0] as usize) << 16) | ((b[1] as usize) << 8) | b[2] as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(valid_name("ellis"));
        assert!(valid_name("the-ellis-family"));
        assert!(!valid_name("ab"));
        assert!(!valid_name("Ellis"));
        assert!(!valid_name("www"));
        assert!(!valid_name("a--b"));
        assert!(!valid_name("ellis-"));
        assert!(!valid_name("1ellis"));
    }

    #[test]
    fn http_host_header() {
        assert_eq!(
            http_host(b"GET / HTTP/1.1\r\nHost: ellis.front.example\r\n\r\n"),
            Parsed::Host("ellis.front.example".into())
        );
        assert_eq!(http_host(b"GET / HTTP/1.1\r\nHost: x"), Parsed::NeedMore);
        assert_eq!(
            http_host(b"GET / HTTP/1.1\r\nUser-Agent: x\r\n\r\n"),
            Parsed::Invalid
        );
        // Reject duplicate Host headers and unsafe characters.
        assert_eq!(
            http_host(
                b"GET / HTTP/1.1\r\nHost: ellis.front.example\r\nHost: evil.example\r\n\r\n"
            ),
            Parsed::Invalid
        );
        assert_eq!(
            http_host(b"GET / HTTP/1.1\r\nHost: evil.com/?x=.ellis.front.example\r\n\r\n"),
            Parsed::Invalid
        );
        assert_eq!(
            http_host(b"GET / HTTP/1.1\r\nHost: evil.com@.ellis.front.example\r\n\r\n"),
            Parsed::Invalid
        );
    }

    #[test]
    fn sni_from_a_real_client_hello() {
        // A minimal ClientHello with server_name "ellis.front.example".
        let host = b"ellis.front.example";
        let mut sni_ext = vec![];
        sni_ext.extend_from_slice(&((host.len() + 3) as u16).to_be_bytes());
        sni_ext.push(0);
        sni_ext.extend_from_slice(&(host.len() as u16).to_be_bytes());
        sni_ext.extend_from_slice(host);
        let mut exts = vec![0, 0];
        exts.extend_from_slice(&(sni_ext.len() as u16).to_be_bytes());
        exts.extend_from_slice(&sni_ext);
        let mut hello = vec![3, 3];
        hello.extend_from_slice(&[0; 32]);
        hello.extend_from_slice(&[0, 0, 2, 0x13, 0x01, 1, 0]);
        hello.extend_from_slice(&(exts.len() as u16).to_be_bytes());
        hello.extend_from_slice(&exts);
        let mut hs = vec![1];
        hs.extend_from_slice(&(hello.len() as u32).to_be_bytes()[1..]);
        hs.extend_from_slice(&hello);
        let mut rec = vec![22, 3, 1];
        rec.extend_from_slice(&(hs.len() as u16).to_be_bytes());
        rec.extend_from_slice(&hs);
        assert_eq!(sni(&rec), Parsed::Host("ellis.front.example".into()));
        assert_eq!(sni(&rec[..10]), Parsed::NeedMore);
        assert_eq!(sni(b"GET / HTTP/1.1"), Parsed::Invalid);
    }

    #[test]
    fn hosts_map_to_names() {
        let r = Relay::new(Config::simple("front.example", "/nonexistent/x.json")).unwrap();
        assert_eq!(r.name_for("ellis.front.example"), Some("ellis".into()));
        assert_eq!(
            r.name_for("chores.apps.ellis.front.example"),
            Some("ellis".into())
        );
        assert_eq!(
            r.name_for("chores--sb1.apps.ellis.front.example"),
            Some("ellis".into())
        );
        assert_eq!(r.name_for("Ellis.Front.Example:443"), Some("ellis".into()));
        assert_eq!(r.name_for("front.example"), None);
        assert_eq!(r.name_for("ellis.elsewhere.example"), None);
        // Arbitrary subdomains or malformed hosts are rejected.
        assert_eq!(r.name_for("foo.ellis.front.example"), None);
        assert_eq!(r.name_for("a.b.apps.ellis.front.example"), None);
        assert_eq!(r.name_for("evil.com/.ellis.front.example"), None);
        assert_eq!(r.name_for("ellis.front.example:notaport"), None);
        assert_eq!(r.name_for("-bad.apps.ellis.front.example"), None);
    }

    #[test]
    fn fingerprint_normalization() {
        let fp = "a".repeat(64);
        assert_eq!(normalize_fingerprint(&fp), Some(fp.clone()));
        assert_eq!(
            normalize_fingerprint(&format!("SHA256:{}", "AA:".repeat(32))),
            Some(fp)
        );
        assert_eq!(normalize_fingerprint("short"), None);
        assert_eq!(normalize_fingerprint(&"g".repeat(64)), None);
    }

    #[test]
    fn corrupt_registry_fails_closed() {
        let dir = std::env::temp_dir().join(format!("hs-relay-bad-{}", random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let reg = dir.join("names.json");
        std::fs::write(&reg, b"{not valid json").unwrap();
        assert!(Relay::new(Config::simple("front.example", &reg)).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn hub_handshake_times_out_for_silent_peer() {
        let dir = std::env::temp_dir().join(format!("hs-relay-to-{}", random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::simple("front.test", dir.join("names.json"));
        cfg.limits.hub_handshake = Duration::from_millis(120);
        let relay = Relay::new(cfg).unwrap();
        let hubs = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = hubs.local_addr().unwrap();
        tokio::spawn(relay.clone().serve_hubs(hubs));

        // Silent TCP client on the hub port should be dropped after hub_handshake.
        let mut sock = TcpStream::connect(addr).await.unwrap();
        let mut buf = [0u8; 16];
        let res = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut buf))
            .await
            .expect("relay should close idle handshake");
        assert!(matches!(res, Ok(0) | Err(_)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn pong_timeout_drops_dead_hub() {
        use ed25519_dalek::{Signer, SigningKey};
        let dir = std::env::temp_dir().join(format!("hs-relay-pong-{}", random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::simple("front.test", dir.join("names.json"));
        cfg.limits.ping_every = Duration::from_millis(50);
        cfg.limits.pong_timeout = Duration::from_millis(120);
        let relay = Relay::new(cfg).unwrap();
        let hubs = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = hubs.local_addr().unwrap();
        tokio::spawn(relay.clone().serve_hubs(hubs));

        let connector = tokio_rustls::TlsConnector::from(Arc::new(
            hub_tls_config(relay.fingerprint()).unwrap(),
        ));
        let tcp = TcpStream::connect(addr).await.unwrap();
        let tls = connector.connect(relay_server_name(), tcp).await.unwrap();
        let (r, mut w) = tokio::io::split(tls);
        let mut r = BufReader::new(r);
        w.write_all(b"{\"hello\":1}\n").await.unwrap();
        let challenge = read_line(&mut r).await.unwrap()["challenge"]
            .as_str()
            .unwrap()
            .to_string();
        let key = SigningKey::from_bytes(&[9u8; 32]);
        let sig = key.sign(signed_message(&challenge, "ellis").as_bytes());
        let claim = json!({
            "name": "ellis",
            "public_key": b64(key.verifying_key().as_bytes()),
            "signature": b64(&sig.to_bytes()),
        });
        w.write_all(format!("{claim}\n").as_bytes()).await.unwrap();
        let ok = read_line(&mut r).await.unwrap();
        assert_eq!(ok["ok"], true);
        assert_eq!(relay.connected(), ["ellis"]);

        // Never answer pings; relay should evict the dead hub.
        for _ in 0..40 {
            if relay.connected().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(relay.connected().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn relay_uri_round_trip() {
        let mut cfg = Config::simple("front.example", "/nonexistent/x.json");
        cfg.invite_code = Some("family-2026".into());
        let r = Relay::new(cfg).unwrap();
        let uri = r.connect_uri("front.example:7835");
        let parsed = parse_relay_uri(&uri).expect("valid uri");
        assert_eq!(parsed.relay, "front.example:7835");
        assert_eq!(parsed.domain, "front.example");
        assert_eq!(parsed.fingerprint, r.fingerprint());
        assert_eq!(parsed.invite_code.as_deref(), Some("family-2026"));

        let alt = r.connect_uri("127.0.0.1:9999");
        let parsed2 = parse_relay_uri(&alt).expect("valid alt uri");
        assert_eq!(parsed2.relay, "127.0.0.1:9999");
        assert_eq!(parsed2.domain, "front.example");
        assert_eq!(parsed2.fingerprint, r.fingerprint());
        assert!(parse_relay_uri("https://example.com").is_none());
        assert!(parse_relay_uri("homestead-relay://front.example:7835?fp=bad").is_none());
    }

    #[test]
    fn invite_code_gates_new_names_but_not_reconnects() {
        use ed25519_dalek::{Signer, SigningKey};
        let dir = std::env::temp_dir().join(format!("hs-relay-inv-{}", random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::simple("front.test", dir.join("names.json"));
        cfg.invite_code = Some("secret-invite".into());
        let r = Relay::new(cfg).unwrap();
        let key = SigningKey::from_bytes(&[3u8; 32]);
        let ch = "abc";
        let sig = b64(&key.sign(signed_message(ch, "ellis").as_bytes()).to_bytes());
        let pk = b64(key.verifying_key().as_bytes());

        // Missing or wrong invite code rejected for a new name.
        assert!(r
            .check_claim(ch, &json!({"name": "ellis", "public_key": pk, "signature": sig}))
            .is_err());
        assert!(r
            .check_claim(
                ch,
                &json!({"name": "ellis", "public_key": pk, "signature": sig, "invite_code": "nope"})
            )
            .is_err());
        // Correct invite code registers the name.
        assert_eq!(
            r.check_claim(
                ch,
                &json!({"name": "ellis", "public_key": pk, "signature": sig, "invite_code": "secret-invite"})
            )
            .unwrap(),
            "ellis"
        );
        // Once registered, reconnecting with the same Ed25519 key no longer needs the invite code.
        assert_eq!(
            r.check_claim(ch, &json!({"name": "ellis", "public_key": pk, "signature": sig}))
                .unwrap(),
            "ellis"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn copy_bidirectional_idle_drops_stalled_streams() {
        let (mut client, mut relay_a) = tokio::io::duplex(1024);
        let (mut relay_b, mut backend) = tokio::io::duplex(1024);
        let task = tokio::spawn(async move {
            copy_bidirectional_idle(&mut relay_a, &mut relay_b, Duration::from_millis(80)).await
        });

        // Active traffic flows through and resets the idle timer.
        client.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        backend.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        backend.write_all(b"pong").await.unwrap();
        client.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"pong");

        // Going silent causes the spliced tunnel to terminate with TimedOut.
        let res = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("splice should finish after idle timeout")
            .unwrap();
        let err = res.expect_err("expected idle timeout error");
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn read_line_strictly_enforces_max_line_even_with_newline_in_first_chunk() {
        let mut oversized = vec![b' '; MAX_LINE + 1];
        oversized.push(b'\n');
        let mut reader = BufReader::new(std::io::Cursor::new(oversized));
        let err = read_line(&mut reader)
            .await
            .expect_err("expected oversized line to fail");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn open_registry_respects_max_registry_names_limit() {
        use ed25519_dalek::{Signer, SigningKey};
        let dir = std::env::temp_dir().join(format!("hs-relay-cap-{}", random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::simple("front.test", dir.join("names.json"));
        cfg.limits.max_registry_names = 1;
        let r = Relay::new(cfg).unwrap();
        let key = SigningKey::from_bytes(&[9u8; 32]);
        let pk = b64(key.verifying_key().as_bytes());
        let ch = "ch1";
        let sig1 = b64(&key.sign(signed_message(ch, "first").as_bytes()).to_bytes());
        let sig2 = b64(&key.sign(signed_message(ch, "second").as_bytes()).to_bytes());

        assert_eq!(
            r.check_claim(ch, &json!({"name": "first", "public_key": pk, "signature": sig1}))
                .unwrap(),
            "first"
        );
        // Second new name fails once registry reaches max_registry_names.
        assert!(r
            .check_claim(ch, &json!({"name": "second", "public_key": pk, "signature": sig2}))
            .is_err());
        // Reconnecting with the existing name still succeeds.
        assert_eq!(
            r.check_claim(ch, &json!({"name": "first", "public_key": pk, "signature": sig1}))
                .unwrap(),
            "first"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn hub_port_per_ip_handshake_cap_prevents_global_starvation() {
        let dir = std::env::temp_dir().join(format!("hs-relay-ipcap-{}", random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::simple("front.test", dir.join("names.json"));
        cfg.limits.max_hub_handshakes = 4;
        cfg.limits.max_hub_handshakes_per_ip = 2;
        cfg.limits.hub_handshake = Duration::from_millis(200);
        let relay = Relay::new(cfg).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(relay.clone().serve_hubs(listener));

        // Open 3 silent sockets from 127.0.0.1; at most 2 acquire hub handshake permits,
        // leaving 2 global permits available for other IPs.
        let _s1 = TcpStream::connect(addr).await.unwrap();
        let _s2 = TcpStream::connect(addr).await.unwrap();
        let _s3 = TcpStream::connect(addr).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            relay.hub_handshake_sem.available_permits() >= 2,
            "single IP must not starve global hub_handshake_sem (available: {})",
            relay.hub_handshake_sem.available_permits()
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

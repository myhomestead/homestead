//! The hub's side of the front door: it keeps a connection open to the
//! relay, dials back for each visitor, and ends TLS itself, so the relay
//! only ever passes encrypted bytes along. Certificates come from Let's
//! Encrypt over HTTP-01 (the relay routes port 80 here too), or are
//! self-signed for development.
//!
//! Turned on with `PATCH /v1/homestead`:
//! `{"remote_access": "relay", "front_door": {"relay": "front.example:7835", "name": "ellis"}}`.
//! It takes effect the next time the hub starts, since the Homestead's
//! address (which passkeys and links use) changes to `https://ellis.front.example`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use axum::Router;
use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use homestead_core::{Error, Result};
use homestead_relay::{
    data_auth, hub_tls_config, normalize_fingerprint, parse_relay_uri, read_line,
    relay_server_name, signed_message, valid_dns_label, valid_name,
};
use hyper_util::rt::TokioTimer;
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::Hub;

/// Renew certificates this long after they were issued (Let's Encrypt's
/// last 90 days).
const RENEW_AFTER: Duration = Duration::from_secs(60 * 24 * 60 * 60);
/// Timeout for connecting to the relay and exchanging handshake messages.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(10);
/// Reconnect if the relay hasn't sent a ping or visitor open in this long.
const CONTROL_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
/// Maximum lifetime for a plain HTTP (port 80) connection (ACME or redirect).
const PLAIN_CONN_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum time allowed for a visitor to send HTTP request headers.
const HTTP_HEADER_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum concurrent visitor connections accepted through the front door.
const MAX_FRONTDOOR_VISITORS: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    /// `relay` (ours) or `cloudflare` (Cloudflare Tunnel).
    #[serde(default = "default_kind")]
    pub kind: String,
    /// The relay's hub port, such as `front.example:7835`. Empty for Cloudflare.
    #[serde(default)]
    pub relay: String,
    /// This Homestead's name there: `ellis` → `ellis.front.example`.
    pub name: String,
    /// The relay's domain. Defaults to the relay's host name.
    #[serde(default)]
    pub domain: String,
    /// `acme` (Let's Encrypt), `acme-staging`, or `self-signed`.
    #[serde(default = "default_certificates")]
    pub certificates: String,
    /// SHA-256 fingerprint (64 hex chars) of the relay's hub-port TLS certificate.
    #[serde(default)]
    pub fingerprint: String,
    /// Optional invite code for claiming a new name on a shared relay.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub invite_code: String,
    /// Optional one-paste `homestead-relay://...` string expanded during `validate`.
    #[serde(default, skip_serializing)]
    pub connect_uri: String,
}

fn default_certificates() -> String {
    "acme".into()
}

fn default_kind() -> String {
    "relay".into()
}

impl Settings {
    pub fn validate(mut self) -> Result<Settings> {
        if !valid_name(&self.name) {
            return Err(Error::invalid(
                "the front door name must be 3-30 lowercase letters, digits and single hyphens",
            ));
        }
        if self.kind == "cloudflare" {
            if self.domain.is_empty() {
                return Err(Error::invalid("the front door needs a domain"));
            }
            return Ok(self);
        }
        if self.kind != "relay" {
            return Err(Error::invalid(
                "the front door's kind is relay or cloudflare",
            ));
        }
        let uri_input = if !self.connect_uri.trim().is_empty() {
            Some(self.connect_uri.trim().to_string())
        } else if self.relay.trim().starts_with("homestead-relay://") {
            Some(self.relay.trim().to_string())
        } else {
            None
        };
        if let Some(raw) = uri_input {
            let parsed = parse_relay_uri(&raw).ok_or_else(|| {
                Error::invalid(
                    "connect string must look like homestead-relay://front.example:7835?fp=<fingerprint>",
                )
            })?;
            self.relay = parsed.relay;
            if self.domain.is_empty() {
                self.domain = parsed.domain;
            }
            if self.fingerprint.is_empty() {
                self.fingerprint = parsed.fingerprint;
            }
            if self.invite_code.is_empty() {
                if let Some(code) = parsed.invite_code {
                    self.invite_code = code;
                }
            }
            self.connect_uri.clear();
        }
        let host = self
            .relay
            .rsplit_once(':')
            .map(|(h, p)| (h, p.parse::<u16>().is_ok()))
            .filter(|(h, ok)| *ok && !h.is_empty())
            .map(|(h, _)| h.to_string())
            .ok_or_else(|| Error::invalid("relay must look like front.example:7835"))?;
        if self.domain.is_empty() {
            self.domain = host;
        }
        if !matches!(
            self.certificates.as_str(),
            "acme" | "acme-staging" | "self-signed"
        ) {
            return Err(Error::invalid(
                "certificates must be acme, acme-staging or self-signed",
            ));
        }
        self.fingerprint = normalize_fingerprint(&self.fingerprint).ok_or_else(|| {
            Error::invalid(
                "front_door.fingerprint must be the relay's 64-character SHA-256 certificate fingerprint",
            )
        })?;
        Ok(self)
    }

    /// The Homestead's address through the front door.
    pub fn origin(&self) -> String {
        format!("https://{}.{}", self.name, self.domain)
    }

    pub fn host(&self) -> String {
        format!("{}.{}", self.name, self.domain)
    }

    /// Whether `host` (already normalized lowercase without port) belongs to
    /// this Homestead for plain HTTP redirects / ACME.
    pub fn allows_plain_host(&self, host: &str) -> bool {
        let base = self.host().to_ascii_lowercase();
        if host == base {
            return true;
        }
        match host.strip_suffix(&format!(".apps.{base}")) {
            Some(label) => valid_dns_label(label),
            None => false,
        }
    }

    pub fn load(hub: &Hub) -> Result<Option<Settings>> {
        Ok(hub
            .store
            .setting("front_door")?
            .and_then(|s| serde_json::from_str(&s).ok()))
    }
}

/// Per-run cancellation handle so hot-swapping the front door cleanly stops
/// previous tasks without cancelling the new ones.
#[derive(Clone, Default)]
pub(crate) struct RunControl {
    pub(crate) stopping: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) stop: Arc<tokio::sync::Notify>,
}

impl RunControl {
    pub(crate) fn is_stopping(&self) -> bool {
        self.stopping.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// The front door's state, kept on the hub.
#[derive(Default)]
pub struct FrontDoor {
    status: Mutex<Value>,
    certs: Mutex<Option<Arc<Certs>>>,
    /// ACME HTTP-01 answers, by token.
    challenges: Mutex<HashMap<String, String>>,
    /// Sidecar-backed front-door secrets (cloud API tokens, ACME account, identity key).
    secrets: Mutex<HashMap<String, String>>,
    /// A setup or removal running in the background, with its steps.
    pub(crate) job: Mutex<Value>,
    /// Poked when apps are installed or removed, so their names follow.
    pub names_changed: tokio::sync::Notify,
    run: Mutex<RunControl>,
}

impl FrontDoor {
    /// For `GET /v1/homestead`.
    pub fn status(&self) -> Value {
        self.status.lock().expect("front door lock").clone()
    }

    pub(crate) fn set(&self, v: Value) {
        *self.status.lock().expect("front door lock") = v;
    }

    /// Adds one field to the status.
    pub(crate) fn note(&self, key: &str, value: &str) {
        let mut s = self.status.lock().expect("front door lock");
        if !s.is_object() {
            *s = json!({});
        }
        s[key] = value.into();
    }

    /// Stops any currently running front door tasks.
    pub(crate) fn stop(&self) {
        let run = self.run.lock().expect("front door lock");
        run.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        run.stop.notify_waiters();
    }

    /// Stops any previous run and returns a fresh cancellation handle for a new one.
    pub(crate) fn begin(&self) -> RunControl {
        let mut run = self.run.lock().expect("front door lock");
        run.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        run.stop.notify_waiters();
        let next = RunControl::default();
        *run = next.clone();
        next
    }
}

/// Starts the front door in the background. `router` is the hub's API, the
/// same one served locally.
pub fn start(hub: Arc<Hub>, router: Router, settings: Settings, cert_dir: PathBuf) {
    let run = hub.front_door.begin();
    let relay_tls_cfg = match hub_tls_config(&settings.fingerprint) {
        Ok(cfg) => cfg,
        Err(why) => {
            hub.front_door.set(json!({
                "state": "error",
                "host": settings.host(),
                "error": format!("front door needs the relay's certificate fingerprint: {why}"),
            }));
            return;
        }
    };
    let certs = Arc::new(Certs {
        dir: cert_dir,
        mode: settings.certificates.clone(),
        settings: settings.clone(),
        hub: Arc::downgrade(&hub),
        cache: Mutex::default(),
        issuing: Mutex::default(),
    });
    let tls_builder = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("TLS versions");
    let mut tls = match crate::frontdoor_mtls::HomesteadClientCertVerifier::new(&hub) {
        Ok(verifier) => tls_builder
            .with_client_cert_verifier(verifier)
            .with_cert_resolver(certs.clone()),
        Err(why) => {
            hub.front_door.set(json!({
                "state": "error",
                "host": settings.host(),
                "error": format!("front door client-auth CA failed to initialize: {why}"),
            }));
            return;
        }
    };
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let link = Link {
        hub: Arc::downgrade(&hub),
        router,
        tls: tokio_rustls::TlsAcceptor::from(Arc::new(tls)),
        relay_tls: tokio_rustls::TlsConnector::from(Arc::new(relay_tls_cfg)),
        visitor_sem: Arc::new(Semaphore::new(MAX_FRONTDOOR_VISITORS)),
        run: run.clone(),
        settings,
    };
    hub.front_door
        .set(json!({"state": "connecting", "host": link.settings.host()}));
    *hub.front_door.certs.lock().expect("front door lock") = Some(certs.clone());
    // Keep certificates current for the Homestead and its installed apps:
    // check on start, every 12 hours, and whenever apps are installed.
    if certs.mode != "self-signed" {
        let c = certs.clone();
        let r = run.clone();
        tokio::spawn(async move {
            c.renew_all().await;
            let mut tick = tokio::time::interval(Duration::from_secs(12 * 60 * 60));
            tick.tick().await;
            loop {
                let Some(hub) = c.hub.upgrade() else {
                    return;
                };
                if r.is_stopping() {
                    return;
                }
                let changed = hub.front_door.names_changed.notified();
                tokio::select! {
                    _ = r.stop.notified() => return,
                    _ = tick.tick() => {}
                    _ = changed => {}
                }
                drop(hub);
                if r.is_stopping() {
                    return;
                }
                c.renew_all().await;
            }
        });
    }
    tokio::spawn(async move { link.run().await });
}

/// Who a request came from through the front door. Its presence also means
/// "not from this computer," whatever address the relay reports.
#[derive(Debug, Clone)]
pub struct FrontDoorClient(pub String);

/// Negotiated TLS SNI hostname on a front-door visitor connection, used to
/// reject mismatched HTTP `Host` headers (`421 Misdirected Request`).
#[derive(Debug, Clone)]
pub struct FrontDoorSni(pub String);

#[derive(Clone)]
struct Link {
    hub: Weak<Hub>,
    router: Router,
    tls: tokio_rustls::TlsAcceptor,
    relay_tls: tokio_rustls::TlsConnector,
    visitor_sem: Arc<Semaphore>,
    run: RunControl,
    settings: Settings,
}

impl Link {
    async fn run(self) {
        let mut wait = Duration::from_secs(1);
        loop {
            let Some(hub) = self.hub.upgrade() else {
                return;
            };
            if self.run.is_stopping() {
                return;
            }
            let mut connected = false;
            let result = self.connect_once(&hub, &mut connected).await;
            if self.run.is_stopping() {
                return;
            }
            if connected {
                wait = Duration::from_secs(1);
            }
            let error = match result {
                Ok(()) => "the front door closed the connection".to_string(),
                Err(e) => e,
            };
            hub.front_door
                .set(json!({"state": "error", "host": self.settings.host(), "error": error}));
            drop(hub);
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = self.run.stop.notified() => return,
            }
            wait = (wait * 2).min(Duration::from_secs(60));
        }
    }

    async fn connect_once(
        &self,
        hub: &Arc<Hub>,
        connected: &mut bool,
    ) -> std::result::Result<(), String> {
        let tcp = tokio::time::timeout(CONTROL_TIMEOUT, TcpStream::connect(&self.settings.relay))
            .await
            .map_err(|_| format!("timed out reaching {}", self.settings.relay))?
            .map_err(|e| format!("couldn't reach {}: {e}", self.settings.relay))?;
        let _ = tcp.set_nodelay(true);
        let tls = tokio::time::timeout(
            CONTROL_TIMEOUT,
            self.relay_tls.connect(relay_server_name(), tcp),
        )
        .await
        .map_err(|_| "timed out establishing TLS to the front door".to_string())?
        .map_err(|e| format!("front door TLS verification failed: {e}"))?;
        let (read, mut write) = tokio::io::split(tls);
        let mut lines = BufReader::new(read);
        let io = |e: std::io::Error| e.to_string();
        let to = |_| "front door timed out".to_string();
        tokio::time::timeout(CONTROL_TIMEOUT, async {
            write.write_all(b"{\"hello\":1}\n").await?;
            write.flush().await
        })
        .await
        .map_err(to)?
        .map_err(io)?;
        let hello = tokio::time::timeout(CONTROL_TIMEOUT, read_line(&mut lines))
            .await
            .map_err(to)?
            .map_err(io)?;
        let challenge = hello["challenge"]
            .as_str()
            .ok_or("the relay sent no challenge")?;
        let key = identity(hub).map_err(|e| e.to_string())?;
        let sig = key.sign(signed_message(challenge, &self.settings.name).as_bytes());
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let mut claim = json!({
            "name": self.settings.name,
            "public_key": b64(key.verifying_key().as_bytes()),
            "signature": b64(&sig.to_bytes()),
        });
        if !self.settings.invite_code.is_empty() {
            claim["invite_code"] = self.settings.invite_code.clone().into();
        }
        tokio::time::timeout(CONTROL_TIMEOUT, async {
            write.write_all(format!("{claim}\n").as_bytes()).await?;
            write.flush().await
        })
        .await
        .map_err(to)?
        .map_err(io)?;
        let answer = tokio::time::timeout(CONTROL_TIMEOUT, read_line(&mut lines))
            .await
            .map_err(to)?
            .map_err(io)?;
        if let Some(e) = answer["error"].as_str() {
            return Err(e.to_string());
        }
        let session_key = answer["session_key"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("the relay sent no session key")?
            .to_string();
        *connected = true;
        hub.front_door
            .set(json!({"state": "connected", "host": answer["host"]}));
        loop {
            let msg = tokio::select! {
                _ = self.run.stop.notified() => return Ok(()),
                res = tokio::time::timeout(CONTROL_IDLE_TIMEOUT, read_line(&mut lines)) => {
                    res.map_err(|_| "front door connection went quiet".to_string())?
                        .map_err(io)?
                }
            };
            if let Some(id) = msg["open"].as_str() {
                if let Ok(permit) = self.visitor_sem.clone().try_acquire_owned() {
                    let link = self.clone();
                    let id = id.to_string();
                    let sk = session_key.clone();
                    tokio::spawn(async move {
                        let _ = link.visitor(id, sk, permit).await;
                    });
                }
            } else if msg.get("ping").is_some() {
                tokio::time::timeout(CONTROL_TIMEOUT, async {
                    write.write_all(b"{\"pong\":1}\n").await?;
                    write.flush().await
                })
                .await
                .map_err(to)?
                .map_err(io)?;
            }
        }
    }

    /// Dials back for one visitor over TLS and serves them.
    async fn visitor(
        self,
        id: String,
        session_key: String,
        _permit: OwnedSemaphorePermit,
    ) -> std::io::Result<()> {
        let tcp = tokio::time::timeout(CONTROL_TIMEOUT, TcpStream::connect(&self.settings.relay))
            .await
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
        let _ = tcp.set_nodelay(true);
        let mut tls_link = tokio::time::timeout(
            CONTROL_TIMEOUT,
            self.relay_tls.connect(relay_server_name(), tcp),
        )
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
        let auth = data_auth(&session_key, &id);
        tokio::time::timeout(CONTROL_TIMEOUT, async {
            tls_link
                .write_all(format!("{}\n", json!({"data": id, "auth": auth})).as_bytes())
                .await?;
            tls_link.flush().await
        })
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
        let mut conn = BufReader::new(tls_link);
        let header = tokio::time::timeout(CONTROL_TIMEOUT, read_line(&mut conn))
            .await
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
        let client = FrontDoorClient(header["client"].as_str().unwrap_or("").to_string());
        if header["port"] == 80 {
            let Some(hub) = self.hub.upgrade() else {
                return Ok(());
            };
            let _ = tokio::time::timeout(
                PLAIN_CONN_TIMEOUT,
                serve_plain(hub, self.settings.clone(), conn),
            )
            .await;
            return Ok(());
        }
        let tls = tokio::time::timeout(Duration::from_secs(15), self.tls.accept(conn))
            .await
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
        let sni = tls
            .get_ref()
            .1
            .server_name()
            .map(|s| s.trim_end_matches('.').to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let client_cert = self.hub.upgrade().and_then(|h| {
            crate::frontdoor_mtls::peer_client_cert(&h, tls.get_ref().1.peer_certificates())
        });
        let router = self.router.clone();
        let svc = tower::ServiceBuilder::new()
            .map_request(move |mut req: axum::http::Request<hyper::body::Incoming>| {
                req.extensions_mut().insert(client.clone());
                if let Some(ref s) = sni {
                    req.extensions_mut().insert(FrontDoorSni(s.clone()));
                }
                if let Some(ref cc) = client_cert {
                    req.extensions_mut().insert(cc.clone());
                }
                req
            })
            .service(router);
        let mut builder =
            hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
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
        Ok(())
    }
}

fn plain_host(req: &axum::http::Request<hyper::body::Incoming>, settings: &Settings) -> Option<String> {
    let raw = req.headers().get("host")?.to_str().ok()?.trim();
    if raw.is_empty() || raw.len() > 253 {
        return None;
    }
    let bare = match raw.split_once(':') {
        Some((h, port)) => {
            if port.is_empty() || port.parse::<u16>().is_err() {
                return None;
            }
            h
        }
        None => raw,
    };
    let lower = bare.strip_suffix('.').unwrap_or(bare).to_ascii_lowercase();
    settings.allows_plain_host(&lower).then_some(lower)
}

fn bad_request() -> axum::http::Response<String> {
    axum::http::Response::builder()
        .status(400)
        .body(String::new())
        .unwrap_or_else(|_| axum::http::Response::new(String::new()))
}

/// Port 80: ACME challenge answers; everything else goes to HTTPS.
async fn serve_plain<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    hub: Arc<Hub>,
    settings: Settings,
    conn: BufReader<S>,
) -> std::io::Result<()> {
    let svc = hyper::service::service_fn(move |req: axum::http::Request<hyper::body::Incoming>| {
        let hub = hub.clone();
        let settings = settings.clone();
        async move {
            let Some(host) = plain_host(&req, &settings) else {
                return Ok::<_, std::convert::Infallible>(bad_request());
            };
            let path = req.uri().path().to_string();
            let res = if let Some(token) = path.strip_prefix("/.well-known/acme-challenge/") {
                let valid_token = !token.is_empty()
                    && token.len() <= 128
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
                let answer = if valid_token {
                    hub.front_door
                        .challenges
                        .lock()
                        .expect("front door lock")
                        .get(token)
                        .cloned()
                } else {
                    None
                };
                match answer {
                    Some(a) => axum::http::Response::builder().status(200).body(a),
                    None => axum::http::Response::builder()
                        .status(404)
                        .body(String::new()),
                }
            } else if !path.starts_with('/') || path.starts_with("//") || path.starts_with("/\\") {
                return Ok(bad_request());
            } else {
                let query = req
                    .uri()
                    .query()
                    .map(|q| format!("?{q}"))
                    .unwrap_or_default();
                axum::http::Response::builder()
                    .status(301)
                    .header("location", format!("https://{host}{path}{query}"))
                    .body(String::new())
            };
            Ok(res.unwrap_or_else(|_| bad_request()))
        }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .serve_connection(hyper_util::rt::TokioIo::new(conn), svc)
        .await;
    Ok(())
}

fn sidecar_path(hub: &Hub) -> Option<PathBuf> {
    hub.cert_dir().map(|d| d.join("frontdoor-secrets.json"))
}

fn read_sidecar_map(path: &std::path::Path) -> HashMap<String, String> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_sidecar_map(path: &std::path::Path, map: &HashMap<String, String>) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| Error::Internal(e.to_string()))?;
    }
    let bytes = serde_json::to_vec(map).map_err(|e| Error::Internal(e.to_string()))?;
    write_secret_file(path, &bytes).map_err(|e| Error::Internal(e.to_string()))
}

/// Persists a front-door secret strictly in the `0o600` sidecar file (never in
/// SQLite `settings`, so cloud API keys and ACME keys stay out of `.hsbackup`).
pub(crate) fn save_secret(hub: &Hub, key: &str, value: &str) -> Result<()> {
    {
        let mut cache = hub.front_door.secrets.lock().expect("front door lock");
        if let Some(path) = sidecar_path(hub) {
            let mut disk = read_sidecar_map(&path);
            if value.is_empty() {
                disk.remove(key);
                cache.remove(key);
            } else {
                disk.insert(key.to_string(), value.to_string());
                cache.insert(key.to_string(), value.to_string());
            }
            write_sidecar_map(&path, &disk)?;
        } else if value.is_empty() {
            cache.remove(key);
        } else {
            cache.insert(key.to_string(), value.to_string());
        }
    }
    // Scrub any legacy SQLite copy so backups never capture this secret.
    if hub
        .store
        .setting(key)?
        .is_some_and(|v| !v.is_empty())
    {
        let _ = hub.store.put_setting(key, "");
    }
    Ok(())
}

/// Loads a front-door secret from the `0o600` sidecar (migrating and clearing
/// any legacy value left in SQLite `settings` from older versions).
pub(crate) fn load_secret(hub: &Hub, key: &str) -> Result<Option<String>> {
    {
        let mut cache = hub.front_door.secrets.lock().expect("front door lock");
        if let Some(v) = cache.get(key).filter(|s| !s.is_empty()) {
            return Ok(Some(v.clone()));
        }
        if let Some(path) = sidecar_path(hub) {
            let disk = read_sidecar_map(&path);
            if let Some(v) = disk.get(key).filter(|s| !s.is_empty()) {
                cache.insert(key.to_string(), v.clone());
                return Ok(Some(v.clone()));
            }
        }
    }
    if let Some(legacy) = hub.store.setting(key)?.filter(|s| !s.is_empty()) {
        let _ = save_secret(hub, key, &legacy);
        return Ok(Some(legacy));
    }
    Ok(None)
}

/// Removes a front-door secret from memory, the `0o600` sidecar, and SQLite.
pub(crate) fn delete_secret(hub: &Hub, key: &str) -> Result<()> {
    save_secret(hub, key, "")
}

/// The key that proves this hub owns its front-door name.
pub(crate) fn identity(hub: &Hub) -> Result<SigningKey> {
    let engine = base64::engine::general_purpose::STANDARD;
    if let Some(stored) = load_secret(hub, "front_door_key")? {
        let bytes: [u8; 32] = engine
            .decode(stored)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Internal("the front door key is damaged".into()))?;
        return Ok(SigningKey::from_bytes(&bytes));
    }
    let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
    save_secret(hub, "front_door_key", &engine.encode(key.to_bytes()))?;
    Ok(key)
}

/// Certificates for the Homestead's names, by host.
struct Certs {
    dir: PathBuf,
    mode: String,
    settings: Settings,
    hub: Weak<Hub>,
    cache: Mutex<HashMap<String, Arc<CertifiedKey>>>,
    issuing: Mutex<HashSet<String>>,
}

impl std::fmt::Debug for Certs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Certs").field("dir", &self.dir).finish()
    }
}

/// RFC 8657 CAA `issue` value pinning certificate issuance to this hub's ACME
/// account URI, so even a compromised relay cannot mint a certificate via
/// HTTP-01 on port 80.
pub fn caa_value(account_uri: &str) -> String {
    format!("letsencrypt.org; accounturi={account_uri}; validationmethods=http-01")
}

/// Returns the hub's saved Let's Encrypt ACME account URI, if registered.
pub fn saved_acme_account_uri(hub: &Hub) -> Option<String> {
    if let Ok(Some(uri)) = hub.store.setting("acme_account_uri") {
        if !uri.is_empty() {
            return Some(uri);
        }
    }
    let saved = load_secret(hub, "acme_account").ok().flatten()?;
    let v: Value = serde_json::from_str(&saved).ok()?;
    v.get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Recommended DNS CAA record text for this hub's ACME account, if available.
pub fn caa_record_for(hub: &Hub) -> Option<String> {
    let uri = saved_acme_account_uri(hub)?;
    Some(format!("0 issue \"{}\"", caa_value(&uri)))
}

/// Loads or creates the hub's Let's Encrypt ACME account, saving its
/// credentials in the `0o600` sidecar and its public account URI in settings
/// (used for DNS CAA `accounturi` pinning).
pub(crate) async fn ensure_acme_account(
    hub: &Hub,
    mode: &str,
) -> std::result::Result<(instant_acme::Account, String), String> {
    use instant_acme::{Account, AccountCredentials, LetsEncrypt, NewAccount};
    let e = |e: instant_acme::Error| e.to_string();
    let account = match load_secret(hub, "acme_account").ok().flatten() {
        Some(saved) => {
            let creds: AccountCredentials =
                serde_json::from_str(&saved).map_err(|e| e.to_string())?;
            Account::builder()
                .map_err(e)?
                .from_credentials(creds)
                .await
                .map_err(e)?
        }
        None => {
            let url = if mode == "acme-staging" {
                LetsEncrypt::Staging
            } else {
                LetsEncrypt::Production
            };
            let (account, creds) = Account::builder()
                .map_err(e)?
                .create(
                    &NewAccount {
                        contact: &[],
                        terms_of_service_agreed: true,
                        only_return_existing: false,
                    },
                    url.url().to_owned(),
                    None,
                )
                .await
                .map_err(e)?;
            let saved = serde_json::to_string(&creds).map_err(|e| e.to_string())?;
            save_secret(hub, "acme_account", &saved).map_err(|e| e.to_string())?;
            account
        }
    };
    let uri = account.id().to_string();
    let _ = hub.store.put_setting("acme_account_uri", &uri);
    Ok((account, uri))
}

pub(crate) fn write_secret_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = PathBuf::from(format!(
        "{}.tmp.{}",
        path.display(),
        homestead_core::ids::random(8)
    ));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    if let Err(e) = f.write_all(bytes).and_then(|()| f.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    drop(f);
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

impl Certs {
    /// Only the Homestead's own name and its installed apps' names, so a
    /// visitor can't make it ask Let's Encrypt for arbitrary certificates.
    fn allowed(&self, host: &str) -> bool {
        let base = self.settings.host();
        if host == base {
            return true;
        }
        let Some(app) = host.strip_suffix(&format!(".apps.{base}")) else {
            return false;
        };
        let Some(hub) = self.hub.upgrade() else {
            return false;
        };
        hub.store.app(app).is_ok_and(|a| a.version.is_some())
    }

    fn path(&self, host: &str) -> PathBuf {
        self.dir.join(format!("{host}.pem"))
    }

    fn load(&self, host: &str) -> Option<Arc<CertifiedKey>> {
        let pem = std::fs::read(self.path(host)).ok()?;
        certified_key(&pem).ok().map(Arc::new)
    }

    fn stale(&self, host: &str) -> bool {
        std::fs::metadata(self.path(host))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_none_or(|age| age > RENEW_AFTER)
    }

    /// Checks and renews certificates for the Homestead and all installed apps.
    async fn renew_all(self: &Arc<Self>) {
        let mut hosts = vec![self.settings.host()];
        if let Some(hub) = self.hub.upgrade() {
            if let Ok(apps) = hub.store.apps() {
                for app in apps {
                    if app.version.is_some() {
                        hosts.push(format!("{}.apps.{}", app.id, self.settings.host()));
                    }
                }
            }
        }
        for host in hosts {
            self.ensure(&host).await;
        }
    }

    /// Makes sure there's a current certificate for `host`, issuing one if
    /// needed.
    async fn ensure(self: &Arc<Self>, host: &str) {
        if !self.stale(host) {
            return;
        }
        if !self
            .issuing
            .lock()
            .expect("certs lock")
            .insert(host.to_string())
        {
            return;
        }
        let result = if self.mode == "self-signed" {
            self_signed(host)
        } else {
            self.acme(host).await
        };
        match result {
            Ok(pem) => {
                let _ = std::fs::create_dir_all(&self.dir);
                let _ = write_secret_file(&self.path(host), pem.as_bytes());
                if let Ok(ck) = certified_key(pem.as_bytes()) {
                    self.cache
                        .lock()
                        .expect("certs lock")
                        .insert(host.to_string(), Arc::new(ck));
                }
            }
            Err(e) => {
                if let Some(hub) = self.hub.upgrade() {
                    let mut status = hub.front_door.status();
                    status["certificate_error"] = format!("{host}: {e}").into();
                    hub.front_door.set(status);
                }
            }
        }
        self.issuing.lock().expect("certs lock").remove(host);
    }

    fn trigger_background_renew(&self, host: String) {
        if let Some(me) = self
            .hub
            .upgrade()
            .and_then(|h| h.front_door.certs.lock().expect("lock").clone())
        {
            tokio::spawn(async move { me.ensure(&host).await });
        }
    }

    /// Let's Encrypt over HTTP-01. The relay routes the challenge request
    /// on port 80 to this hub, which answers it in `serve_plain`.
    async fn acme(&self, host: &str) -> std::result::Result<String, String> {
        use instant_acme::{ChallengeType, Identifier, NewOrder, OrderStatus, RetryPolicy};
        let hub = self.hub.upgrade().ok_or("the hub stopped")?;
        let e = |e: instant_acme::Error| e.to_string();
        let (account, _) = ensure_acme_account(&hub, &self.mode).await?;
        let ids = [Identifier::Dns(host.to_string())];
        let mut order = account.new_order(&NewOrder::new(&ids)).await.map_err(e)?;
        let mut tokens = Vec::new();
        {
            let mut authorizations = order.authorizations();
            while let Some(authz) = authorizations.next().await {
                let mut authz = authz.map_err(e)?;
                if authz.status == instant_acme::AuthorizationStatus::Valid {
                    continue;
                }
                let mut challenge = authz
                    .challenge(ChallengeType::Http01)
                    .ok_or("no HTTP-01 challenge offered")?;
                let token = challenge.token.clone();
                let answer = challenge.key_authorization().as_str().to_string();
                hub.front_door
                    .challenges
                    .lock()
                    .expect("front door lock")
                    .insert(token.clone(), answer);
                tokens.push(token);
                challenge.set_ready().await.map_err(e)?;
            }
        }
        let status = order.poll_ready(&RetryPolicy::default()).await.map_err(e);
        for t in &tokens {
            hub.front_door
                .challenges
                .lock()
                .expect("front door lock")
                .remove(t);
        }
        if status? != OrderStatus::Ready {
            return Err("Let's Encrypt didn't accept the challenge".into());
        }
        let key = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
        let csr = rcgen::CertificateParams::new(vec![host.to_string()])
            .and_then(|p| p.serialize_request(&key))
            .map_err(|e| e.to_string())?;
        order.finalize_csr(csr.der()).await.map_err(e)?;
        let chain = order
            .poll_certificate(&RetryPolicy::default())
            .await
            .map_err(e)?;
        Ok(format!("{}{chain}", key.serialize_pem()))
    }
}

impl ResolvesServerCert for Certs {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let host = hello.server_name()?.to_ascii_lowercase();
        if !self.allowed(&host) {
            return None;
        }
        if let Some(ck) = self.cache.lock().expect("certs lock").get(&host).cloned() {
            if self.mode != "self-signed" && self.stale(&host) {
                self.trigger_background_renew(host);
            }
            return Some(ck);
        }
        if let Some(ck) = self.load(&host) {
            self.cache
                .lock()
                .expect("certs lock")
                .insert(host.clone(), ck.clone());
            if self.mode != "self-signed" && self.stale(&host) {
                self.trigger_background_renew(host);
            }
            return Some(ck);
        }
        if self.mode == "self-signed" {
            let pem = self_signed(&host).ok()?;
            let ck = Arc::new(certified_key(pem.as_bytes()).ok()?);
            self.cache
                .lock()
                .expect("certs lock")
                .insert(host, ck.clone());
            return Some(ck);
        }
        // Ask for one; this visitor sees an error, the next one won't.
        self.trigger_background_renew(host);
        None
    }
}

fn self_signed(host: &str) -> std::result::Result<String, String> {
    let now = time::OffsetDateTime::now_utc();
    let mut params = rcgen::CertificateParams::new(vec![host.to_string()])
        .map_err(|e| e.to_string())?;
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(365);
    let key = rcgen::KeyPair::generate().map_err(|e| e.to_string())?;
    let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
    Ok(format!("{}{}", key.serialize_pem(), cert.pem()))
}

/// A PEM file with a private key and its certificate chain.
pub(crate) fn certified_key(pem: &[u8]) -> std::result::Result<CertifiedKey, String> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let key = PrivateKeyDer::from_pem_slice(pem).map_err(|e| e.to_string())?;
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(pem)
        .collect::<std::result::Result<_, _>>()
        .map_err(|e| e.to_string())?;
    if chain.is_empty() {
        return Err("no certificate".into());
    }
    let signer = rustls::crypto::ring::sign::any_supported_type(&key).map_err(|e| e.to_string())?;
    Ok(CertifiedKey::new(chain, signer))
}

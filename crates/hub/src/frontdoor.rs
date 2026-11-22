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
use homestead_relay::{read_line, signed_message, valid_name};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::Hub;

/// Renew certificates this long after they were issued (Let's Encrypt's
/// last 90 days).
const RENEW_AFTER: Duration = Duration::from_secs(60 * 24 * 60 * 60);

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
        Ok(self)
    }

    /// The Homestead's address through the front door.
    pub fn origin(&self) -> String {
        format!("https://{}.{}", self.name, self.domain)
    }

    pub fn host(&self) -> String {
        format!("{}.{}", self.name, self.domain)
    }

    pub fn load(hub: &Hub) -> Result<Option<Settings>> {
        Ok(hub
            .store
            .setting("front_door")?
            .and_then(|s| serde_json::from_str(&s).ok()))
    }
}

/// The front door's state, kept on the hub.
#[derive(Default)]
pub struct FrontDoor {
    status: Mutex<Value>,
    certs: Mutex<Option<Arc<Certs>>>,
    /// ACME HTTP-01 answers, by token.
    challenges: Mutex<HashMap<String, String>>,
    /// A setup or removal running in the background, with its steps.
    pub(crate) job: Mutex<Value>,
    /// Poked when apps are installed or removed, so their names follow.
    pub names_changed: tokio::sync::Notify,
    stop: Arc<tokio::sync::Notify>,
    stopping: std::sync::atomic::AtomicBool,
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

    /// Stops what's running for the front door, before it's removed.
    pub(crate) fn stop(&self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.stop.notify_waiters();
    }

    pub(crate) fn stopping(&self) -> bool {
        self.stopping.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn stop_signal(&self) -> Arc<tokio::sync::Notify> {
        self.stop.clone()
    }
}

/// Starts the front door in the background. `router` is the hub's API, the
/// same one served locally.
pub fn start(hub: Arc<Hub>, router: Router, settings: Settings, cert_dir: PathBuf) {
    let certs = Arc::new(Certs {
        dir: cert_dir,
        mode: settings.certificates.clone(),
        settings: settings.clone(),
        hub: Arc::downgrade(&hub),
        cache: Mutex::default(),
        issuing: Mutex::default(),
    });
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("TLS versions")
    .with_no_client_auth()
    .with_cert_resolver(certs.clone());
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let link = Link {
        hub: Arc::downgrade(&hub),
        router,
        tls: tokio_rustls::TlsAcceptor::from(Arc::new(tls)),
        settings,
    };
    hub.front_door
        .set(json!({"state": "connecting", "host": link.settings.host()}));
    *hub.front_door.certs.lock().expect("front door lock") = Some(certs.clone());
    // Have the main certificate ready before the first visitor.
    if certs.mode != "self-signed" {
        let c = certs.clone();
        let host = link.settings.host();
        tokio::spawn(async move { c.ensure(&host).await });
    }
    tokio::spawn(async move { link.run().await });
}

/// Who a request came from through the front door. Its presence also means
/// "not from this computer," whatever address the relay reports.
#[derive(Debug, Clone)]
pub struct FrontDoorClient(pub String);

#[derive(Clone)]
struct Link {
    hub: Weak<Hub>,
    router: Router,
    tls: tokio_rustls::TlsAcceptor,
    settings: Settings,
}

impl Link {
    async fn run(self) {
        let mut wait = Duration::from_secs(1);
        loop {
            let Some(hub) = self.hub.upgrade() else {
                return;
            };
            let result = self.connect_once(&hub).await;
            let error = match result {
                Ok(()) => "the front door closed the connection".to_string(),
                Err(e) => e,
            };
            hub.front_door
                .set(json!({"state": "error", "host": self.settings.host(), "error": error}));
            drop(hub);
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_secs(60));
        }
    }

    async fn connect_once(&self, hub: &Arc<Hub>) -> std::result::Result<(), String> {
        let stream = TcpStream::connect(&self.settings.relay)
            .await
            .map_err(|e| format!("couldn't reach {}: {e}", self.settings.relay))?;
        let _ = stream.set_nodelay(true);
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read);
        let io = |e: std::io::Error| e.to_string();
        write.write_all(b"{\"hello\":1}\n").await.map_err(io)?;
        let hello = read_line(&mut lines).await.map_err(io)?;
        let challenge = hello["challenge"]
            .as_str()
            .ok_or("the relay sent no challenge")?;
        let key = identity(hub).map_err(|e| e.to_string())?;
        let sig = key.sign(signed_message(challenge, &self.settings.name).as_bytes());
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let claim = json!({
            "name": self.settings.name,
            "public_key": b64(key.verifying_key().as_bytes()),
            "signature": b64(&sig.to_bytes()),
        });
        write
            .write_all(format!("{claim}\n").as_bytes())
            .await
            .map_err(io)?;
        let answer = read_line(&mut lines).await.map_err(io)?;
        if let Some(e) = answer["error"].as_str() {
            return Err(e.to_string());
        }
        hub.front_door
            .set(json!({"state": "connected", "host": answer["host"]}));
        loop {
            let msg = read_line(&mut lines).await.map_err(io)?;
            if let Some(id) = msg["open"].as_str() {
                let link = self.clone();
                let id = id.to_string();
                tokio::spawn(async move {
                    let _ = link.visitor(id).await;
                });
            } else if msg.get("ping").is_some() {
                write.write_all(b"{\"pong\":1}\n").await.map_err(io)?;
            }
        }
    }

    /// Dials back for one visitor and serves them.
    async fn visitor(self, id: String) -> std::io::Result<()> {
        let mut stream = TcpStream::connect(&self.settings.relay).await?;
        let _ = stream.set_nodelay(true);
        stream
            .write_all(format!("{}\n", json!({"data": id})).as_bytes())
            .await?;
        let mut conn = BufReader::new(stream);
        let header = read_line(&mut conn).await?;
        let client = FrontDoorClient(header["client"].as_str().unwrap_or("").to_string());
        if header["port"] == 80 {
            let Some(hub) = self.hub.upgrade() else {
                return Ok(());
            };
            return serve_plain(hub, conn).await;
        }
        let tls = tokio::time::timeout(Duration::from_secs(15), self.tls.accept(conn))
            .await
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
        let router = self.router.clone();
        let svc = tower::ServiceBuilder::new()
            .map_request(move |mut req: axum::http::Request<hyper::body::Incoming>| {
                req.extensions_mut().insert(client.clone());
                req
            })
            .service(router);
        let _ = hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new())
            .serve_connection_with_upgrades(
                hyper_util::rt::TokioIo::new(tls),
                hyper_util::service::TowerToHyperService::new(svc),
            )
            .await;
        Ok(())
    }
}

/// Port 80: ACME challenge answers; everything else goes to HTTPS.
async fn serve_plain(hub: Arc<Hub>, conn: BufReader<TcpStream>) -> std::io::Result<()> {
    let svc = hyper::service::service_fn(move |req: axum::http::Request<hyper::body::Incoming>| {
        let hub = hub.clone();
        async move {
            let path = req.uri().path().to_string();
            let res = if let Some(token) = path.strip_prefix("/.well-known/acme-challenge/") {
                let answer = hub
                    .front_door
                    .challenges
                    .lock()
                    .expect("front door lock")
                    .get(token)
                    .cloned();
                match answer {
                    Some(a) => axum::http::Response::builder().status(200).body(a),
                    None => axum::http::Response::builder()
                        .status(404)
                        .body(String::new()),
                }
            } else {
                let host = req
                    .headers()
                    .get("host")
                    .and_then(|h| h.to_str().ok())
                    .unwrap_or("")
                    .split(':')
                    .next()
                    .unwrap_or("")
                    .to_string();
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
            Ok::<_, std::convert::Infallible>(res.expect("response"))
        }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(hyper_util::rt::TokioIo::new(conn), svc)
        .await;
    Ok(())
}

/// The key that proves this hub owns its front-door name.
pub(crate) fn identity(hub: &Hub) -> Result<SigningKey> {
    let engine = base64::engine::general_purpose::STANDARD;
    if let Some(stored) = hub.store.setting("front_door_key")? {
        let bytes: [u8; 32] = engine
            .decode(stored)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Internal("the front door key is damaged".into()))?;
        return Ok(SigningKey::from_bytes(&bytes));
    }
    let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
    hub.store
        .put_setting("front_door_key", &engine.encode(key.to_bytes()))?;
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
                if std::fs::write(self.path(host), &pem).is_ok() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = std::fs::set_permissions(
                            self.path(host),
                            std::fs::Permissions::from_mode(0o600),
                        );
                    }
                }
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

    /// Let's Encrypt over HTTP-01. The relay routes the challenge request
    /// on port 80 to this hub, which answers it in `serve_plain`.
    async fn acme(&self, host: &str) -> std::result::Result<String, String> {
        use instant_acme::{
            Account, AccountCredentials, ChallengeType, Identifier, LetsEncrypt, NewAccount,
            NewOrder, OrderStatus, RetryPolicy,
        };
        let hub = self.hub.upgrade().ok_or("the hub stopped")?;
        let e = |e: instant_acme::Error| e.to_string();
        let account = match hub.store.setting("acme_account").ok().flatten() {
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
                let url = if self.mode == "acme-staging" {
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
                hub.store
                    .put_setting("acme_account", &saved)
                    .map_err(|e| e.to_string())?;
                account
            }
        };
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
        if let Some(ck) = self.cache.lock().expect("certs lock").get(&host) {
            return Some(ck.clone());
        }
        if let Some(ck) = self.load(&host) {
            self.cache
                .lock()
                .expect("certs lock")
                .insert(host.clone(), ck.clone());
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
        if let Some(me) = self
            .hub
            .upgrade()
            .and_then(|h| h.front_door.certs.lock().expect("lock").clone())
        {
            tokio::spawn(async move { me.ensure(&host).await });
        }
        None
    }
}

fn self_signed(host: &str) -> std::result::Result<String, String> {
    let ck =
        rcgen::generate_simple_self_signed(vec![host.to_string()]).map_err(|e| e.to_string())?;
    Ok(format!(
        "{}{}",
        ck.signing_key.serialize_pem(),
        ck.cert.pem()
    ))
}

/// A PEM file with a private key and its certificate chain.
fn certified_key(pem: &[u8]) -> std::result::Result<CertifiedKey, String> {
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

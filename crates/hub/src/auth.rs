//! Sign-in and access management.
//!
//! | What | Route | Who |
//! | --- | --- | --- |
//! | Homestead name, setup state | `GET /v1/homestead` | anyone |
//! | First-run setup | `POST /v1/homestead:setup` | holder of the setup code |
//! | Add a passkey | `POST /v1/people/{id}:startPasskeyRegistration`, then `:finishPasskeyRegistration` | that person or an admin |
//! | Sign in | `POST /v1/sessions:startPasskeySignIn`, then `sessions:finishPasskeySignIn` | anyone with a passkey |
//! | Sign out | `POST /v1/sessions:signOut` | signed in |
//! | Who am I | `GET /v1/sessions/current` | signed in |
//! | Apps | `GET /v1/apps` (members & admins); `POST /v1/apps`, `GET/DELETE /v1/apps/{id}`, `POST /v1/apps/{id}:issueToken` (admins) | members, admins |
//! | Invites | `GET/POST /v1/invites`, `DELETE /v1/invites/{id}` | admins |
//! | Claim an invite | `POST /v1/invites/{id}:claim` | the guest's device |
//! | Devices | `GET /v1/people/{id}/devices`, `DELETE .../devices/{id}` | that person or an admin |
//! | Passkeys | `GET /v1/people/{id}/passkeys`, `DELETE .../passkeys/{id}` | that person or an admin |
//! | Revoke all access | `POST /v1/people/{id}:revokeAllAccess` | admins |
//! | Access change log | `GET /v1/auth-events?target=` | admins |
//!
//! Setup, sign-in and invite claims are rate limited.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap};
use homestead_core::auth::{hash_secret, App, Role};
use homestead_core::{ids, Error, Principal, Store};
use serde::Deserialize;
use serde_json::{json, Value};
use webauthn_rs::prelude::{
    DiscoverableAuthentication, DiscoverableKey, Passkey as WebauthnPasskey, PasskeyAuthentication,
    PasskeyRegistration, PublicKeyCredential, RegisterPublicKeyCredential, Url, Uuid, Webauthn,
    WebauthnBuilder,
};

use crate::{ok_json, ApiError, ApiResult, AppState};

/// How long a passkey ceremony may take between its start and finish.
const CEREMONY_TTL: Duration = Duration::from_secs(5 * 60);

pub struct Config {
    /// The origin browsers use to reach the hub, such as
    /// `http://localhost:8787`. Passkeys are bound to its host.
    pub origin: String,
    /// One-time code that authorizes first-run setup. `None` once set up.
    pub setup_code: Option<String>,
    /// Set for a sandbox: its ID, which app origins carry so previews stay
    /// apart from the real Homestead's apps.
    pub sandbox: Option<String>,
    /// A secret the desktop app on this computer uses to sign in an admin.
    pub local_key: Option<String>,
}

enum Ceremony {
    Register {
        person: String,
        display_name: String,
        state: PasskeyRegistration,
    },
    SignIn {
        person: String,
        state: PasskeyAuthentication,
    },
    DiscoverableSignIn {
        state: DiscoverableAuthentication,
    },
    StepUp {
        person: String,
        token_hash: String,
        state: PasskeyAuthentication,
    },
}

/// Counts attempts per key in a sliding window.
#[derive(Default)]
struct Limiter {
    hits: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl Limiter {
    fn check(&self, key: &str, max: usize, window: Duration) -> Result<(), ApiError> {
        let mut hits = self.hits.lock().expect("limiter lock");
        if hits.len() > 10_000 {
            hits.retain(|_, q| q.back().is_some_and(|t| t.elapsed() < window));
        }
        let q = hits.entry(key.to_string()).or_default();
        while q.front().is_some_and(|t| t.elapsed() >= window) {
            q.pop_front();
        }
        if q.len() >= max {
            return Err(ApiError(Error::ResourceExhausted(
                "too many tries; wait a few minutes and try again".into(),
            )));
        }
        q.push_back(Instant::now());
        Ok(())
    }
}

const TEN_MINUTES: Duration = Duration::from_secs(600);

struct OriginState {
    origin: String,
    webauthn: Webauthn,
}

fn build_origin_state(raw: &str) -> Result<OriginState, String> {
    let trimmed = raw.trim_end_matches('/');
    let origin = Url::parse(trimmed).map_err(|e| format!("bad origin {raw}: {e}"))?;
    let rp_id = origin
        .host_str()
        .ok_or_else(|| format!("origin {raw} has no host"))?
        .to_string();
    let webauthn = WebauthnBuilder::new(&rp_id, &origin)
        .and_then(|b| b.rp_name("Homestead").build())
        .map_err(|e| format!("passkeys can't use origin {raw}: {e}"))?;
    Ok(OriginState {
        origin: trimmed.to_string(),
        webauthn,
    })
}

pub struct Hub {
    sandbox: Option<String>,
    local_key: Option<String>,
    pub sandboxes: crate::sandboxes::Sandboxes,
    /// Set once the hub is shared, for background work that outlives a request.
    me: std::sync::OnceLock<std::sync::Weak<Hub>>,
    /// Set by `serve::start` so front-door setup/removal can start and stop live.
    runtime_handle: std::sync::OnceLock<(axum::Router, std::path::PathBuf)>,
    pub store: Store,
    pub runtime: crate::runtime::Runtime,
    /// Bounds concurrent CPU-intensive media variant derivations (image/HEIC/video).
    pub media_semaphore: std::sync::Arc<tokio::sync::Semaphore>,
    /// Serializes backup writes + pruning/GC on this hub.
    pub(crate) backup_lock: Mutex<()>,
    limiter: Limiter,
    local_origin: Mutex<String>,
    lan_info: Mutex<Option<(std::net::Ipv4Addr, u16)>>,
    origin_state: std::sync::RwLock<OriginState>,
    setup_code: Mutex<Option<String>>,
    ceremonies: Mutex<HashMap<String, (Instant, Ceremony)>>,
    pub front_door: crate::frontdoor::FrontDoor,
    pub front_door_policy: crate::frontdoor_policy::PolicyState,
    pub pairings: crate::pairing::DevicePairings,
    pub lan_https: crate::lan_https::LanHttps,
    pub source_oauth: crate::source_oauth::SourceOAuthState,
    pub pipelines: crate::pipelines::PipelineRunnerState,
    pub(crate) registry_cache: Mutex<Option<crate::registry::CachedRegistry>>,
    flat_hosts: std::sync::atomic::AtomicBool,
    /// Tests only: let app descriptions come from plain HTTP on this
    /// computer. Never set in a real Homestead.
    local_documents: std::sync::atomic::AtomicBool,
    sandbox_ai_mode: std::sync::RwLock<crate::ai::SandboxAiMode>,
}

impl Hub {
    pub fn new(store: Store, config: Config) -> Result<Hub, String> {
        let origin_state = build_origin_state(&config.origin)?;
        let local_origin = origin_state.origin.clone();
        if let Err(e) = store.migrate_legacy_steward_ai() {
            eprintln!("ai migration warning: {e}");
        }
        let default_sandbox_ai = if config.sandbox.is_some() {
            crate::ai::SandboxAiMode::Stub
        } else {
            crate::ai::SandboxAiMode::None
        };
        let hub = Hub {
            store,
            local_origin: Mutex::new(local_origin),
            lan_info: Mutex::new(None),
            origin_state: std::sync::RwLock::new(origin_state),
            setup_code: Mutex::new(config.setup_code),
            limiter: Limiter::default(),
            sandbox: config.sandbox,
            local_key: config.local_key,
            sandboxes: Default::default(),
            me: std::sync::OnceLock::new(),
            runtime_handle: std::sync::OnceLock::new(),
            runtime: crate::runtime::Runtime::default(),
            media_semaphore: std::sync::Arc::new(tokio::sync::Semaphore::new(4)),
            backup_lock: Mutex::new(()),
            ceremonies: Mutex::new(HashMap::new()),
            front_door: Default::default(),
            front_door_policy: Default::default(),
            pairings: Default::default(),
            lan_https: Default::default(),
            source_oauth: Default::default(),
            pipelines: Default::default(),
            registry_cache: Mutex::new(None),
            flat_hosts: Default::default(),
            local_documents: Default::default(),
            sandbox_ai_mode: std::sync::RwLock::new(default_sandbox_ai),
        };
        crate::pages::refresh_all_app_ide_files(&hub);
        Ok(hub)
    }

    pub(crate) fn limiter_check(
        &self,
        key: &str,
        max: usize,
        window: Duration,
    ) -> Result<(), ApiError> {
        self.limiter.check(key, max, window)
    }

    /// Fails unless the Homestead isn't set up yet and `code` is its setup code.
    pub(crate) fn check_setup_code(&self, code: &str) -> Result<(), ApiError> {
        let guard = self.setup_code.lock().expect("setup lock");
        match guard.as_deref() {
            Some(expected) if hash_secret(expected) == hash_secret(code) => Ok(()),
            Some(_) => Err(ApiError(Error::PermissionDenied(
                "that setup code isn't right".into(),
            ))),
            None => Err(ApiError(Error::FailedPrecondition(
                "this Homestead is already set up".into(),
            ))),
        }
    }

    pub(crate) fn finish_setup(&self) {
        *self.setup_code.lock().expect("setup lock") = None;
    }

    fn start_ceremony(&self, ceremony: Ceremony) -> String {
        let id = ids::random(24);
        let mut map = self.ceremonies.lock().expect("ceremonies lock");
        map.retain(|_, (t, _)| t.elapsed() < CEREMONY_TTL);
        if map.len() >= 1024 {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, (t, _))| *t)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(id.clone(), (Instant::now(), ceremony));
        id
    }

    fn take_ceremony(&self, id: &str) -> Result<Ceremony, ApiError> {
        let mut map = self.ceremonies.lock().expect("ceremonies lock");
        match map.remove(id) {
            Some((t, c)) if t.elapsed() < CEREMONY_TTL => Ok(c),
            _ => Err(ApiError(Error::FailedPrecondition(
                "that passkey request expired; start again".into(),
            ))),
        }
    }
}

/// Returns the trusted client IP bucket stamped by `mark_peer`, or `"local"`.
pub(crate) fn client_ip(headers: &HeaderMap) -> &str {
    headers
        .get("x-homestead-client-ip")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or("local")
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

pub const COOKIE: &str = "hs_session";
pub const HOST_COOKIE: &str = "__Host-hs_session";

fn find_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
}

/// The session cookie's value, if the request carries one.
///
/// Over the public front door (always HTTPS), only `__Host-hs_session` is
/// accepted so sibling subdomains on a shared relay domain cannot perform
/// `Domain=.example` cookie tossing. Locally/LAN HTTP falls back to `hs_session`.
pub fn cookie(headers: &HeaderMap) -> Option<&str> {
    if headers.get("x-homestead-via-front-door").is_some() {
        return find_cookie(headers, HOST_COOKIE);
    }
    find_cookie(headers, HOST_COOKIE).or_else(|| find_cookie(headers, COOKIE))
}

/// Raw bearer or session cookie token carried by `headers`, if any.
pub(crate) fn raw_token(headers: &HeaderMap) -> Option<&str> {
    bearer(headers).or_else(|| cookie(headers))
}

/// The caller of a request that changes something. A bearer token works as
/// is. A cookie also needs the `X-Homestead-Request` header, which other
/// sites can't send, so a cookie alone can't be used for cross-site writes.
pub(crate) fn require(hub: &Hub, headers: &HeaderMap) -> Result<Principal, ApiError> {
    if let Some(token) = bearer(headers) {
        return Ok(hub.store.authenticate(token)?);
    }
    if let Some(token) = cookie(headers) {
        if !headers.contains_key("x-homestead-request") {
            return Err(ApiError(Error::PermissionDenied(
                "requests signed in with a cookie need the X-Homestead-Request header".into(),
            )));
        }
        return Ok(hub.store.authenticate(token)?);
    }
    Err(ApiError(Error::Unauthenticated("sign in first".into())))
}

/// The caller of a request that only reads, such as a page load or an image.
/// The session cookie alone is enough.
pub(crate) fn require_read(hub: &Hub, headers: &HeaderMap) -> Result<Principal, ApiError> {
    if let Some(token) = bearer(headers).or_else(|| cookie(headers)) {
        return Ok(hub.store.authenticate(token)?);
    }
    Err(ApiError(Error::Unauthenticated("sign in first".into())))
}

impl Hub {
    /// Records the shared handle; called once by the router.
    pub(crate) fn set_shared(self: &std::sync::Arc<Self>) {
        let _ = self.me.set(std::sync::Arc::downgrade(self));
    }

    /// The shared handle, for spawning background work.
    pub fn shared(&self) -> Option<std::sync::Arc<Hub>> {
        self.me.get().and_then(std::sync::Weak::upgrade)
    }

    /// Configures how a sandbox hub handles AI calls (`Stub` or capped `Live`).
    pub fn set_sandbox_ai_mode(&self, mode: crate::ai::SandboxAiMode) {
        *self.sandbox_ai_mode.write().expect("sandbox ai mode lock") = mode;
    }

    /// Returns this hub's sandbox AI mode (`None` for a real Homestead).
    pub fn sandbox_ai_mode(&self) -> crate::ai::SandboxAiMode {
        self.sandbox_ai_mode
            .read()
            .expect("sandbox ai mode lock")
            .clone()
    }

    pub fn origin(&self) -> String {
        self.origin_state
            .read()
            .expect("origin lock")
            .origin
            .clone()
    }

    pub(crate) fn webauthn(&self) -> Webauthn {
        self.origin_state
            .read()
            .expect("origin lock")
            .webauthn
            .clone()
    }

    /// Updates the hub's active origin and WebAuthn Relying Party configuration live.
    pub fn set_origin(&self, new_origin: &str) -> Result<(), String> {
        let state = build_origin_state(new_origin)?;
        *self.origin_state.write().expect("origin lock") = state;
        Ok(())
    }

    pub(crate) fn configure_front_door_runtime(
        &self,
        router: axum::Router,
        cert_dir: std::path::PathBuf,
        local_origin: String,
    ) {
        *self.local_origin.lock().expect("local origin lock") =
            local_origin.trim_end_matches('/').to_string();
        let _ = self.runtime_handle.set((router, cert_dir));
    }

    pub(crate) fn has_front_door_runtime(&self) -> bool {
        self.runtime_handle.get().is_some()
    }

    pub(crate) fn cert_dir(&self) -> Option<std::path::PathBuf> {
        self.runtime_handle.get().map(|(_, dir)| dir.clone())
    }

    pub(crate) fn runtime_parts(&self) -> Option<(axum::Router, std::path::PathBuf)> {
        self.runtime_handle
            .get()
            .map(|(router, dir)| (router.clone(), dir.clone()))
    }

    pub fn lan_https_origin(&self) -> Option<String> {
        self.lan_https.active_origin().or_else(|| {
            crate::lan_https::Settings::load(self)
                .ok()
                .flatten()
                .map(|s| s.origin())
        })
    }

    pub fn set_lan_info(&self, ip: std::net::Ipv4Addr, port: u16) {
        *self.lan_info.lock().expect("lan info lock") = Some((ip, port));
    }

    pub fn lan_ip(&self) -> Option<String> {
        self.lan_info
            .lock()
            .expect("lan info lock")
            .map(|(ip, _)| ip.to_string())
    }

    /// True when this `Hub` is an in-memory throwaway sandbox.
    pub fn is_sandbox(&self) -> bool {
        self.sandbox.is_some()
    }

    /// Home Wi-Fi `.local` origin (e.g. `http://ellis-homestead.local:8787`),
    /// set when the hub is listening on the local network.
    pub fn lan_origin(&self) -> Option<String> {
        let (_, port) = (*self.lan_info.lock().expect("lan info lock"))?;
        let host = crate::lan::mdns_host(self);
        if port == 80 {
            Some(format!("http://{host}"))
        } else {
            Some(format!("http://{host}:{port}"))
        }
    }

    /// Home Wi-Fi direct IP origin (e.g. `http://192.168.1.42:8787`), which works
    /// on phones without relying on mDNS `.local` resolution.
    pub fn lan_ip_origin(&self) -> Option<String> {
        let (ip, port) = (*self.lan_info.lock().expect("lan info lock"))?;
        if port == 80 {
            Some(format!("http://{ip}"))
        } else {
            Some(format!("http://{ip}:{port}"))
        }
    }

    /// The local HTTP port the hub is listening on, if known.
    pub fn local_port(&self) -> Option<u16> {
        if let Some((_, port)) = *self.lan_info.lock().expect("lan info lock") {
            return Some(port);
        }
        let local = self.local_origin.lock().expect("local origin lock").clone();
        Url::parse(&local).ok().and_then(|u| u.port())
    }

    /// Updates the loopback origin used by local agent harnesses (e.g. once an
    /// ephemeral test port is bound).
    pub fn set_local_origin(&self, origin: &str) {
        *self.local_origin.lock().expect("local origin lock") =
            origin.trim_end_matches('/').to_string();
    }

    /// Loopback HTTP MCP endpoint for local harness subprocesses on this
    /// computer, bypassing any remote front door or TLS layer.
    pub fn local_mcp_url(&self) -> String {
        if let Some(port) = self.local_port() {
            return format!("http://127.0.0.1:{port}/mcp");
        }
        let local = self.local_origin.lock().expect("local origin lock").clone();
        format!("{}/mcp", local.trim_end_matches('/'))
    }

    /// Applies the currently saved `remote_access` and `front_door` settings live,
    /// updating the hub's origin/WebAuthn and starting or stopping the front door
    /// without needing a restart.
    pub(crate) fn apply_front_door(self: &std::sync::Arc<Self>) -> Result<(), String> {
        let remote_access = self
            .store
            .setting("remote_access")
            .map_err(|e| e.to_string())?
            .unwrap_or_else(|| "local".into());
        let front_door = if remote_access == "relay" {
            crate::frontdoor::Settings::load(self).map_err(|e| e.to_string())?
        } else {
            None
        };
        if let Some(settings) = front_door {
            self.set_origin(&settings.origin())?;
            self.set_flat_app_hosts(settings.kind == "cloudflare");
            if let Some((router, cert_dir)) = self.runtime_handle.get() {
                if settings.kind == "cloudflare" {
                    crate::cloudflare::start(self.clone(), router.clone());
                } else {
                    crate::frontdoor::start(
                        self.clone(),
                        router.clone(),
                        settings,
                        cert_dir.clone(),
                    );
                }
            }
        } else {
            self.front_door.stop();
            self.front_door.set(json!({"state": "off"}));
            self.set_flat_app_hosts(false);
            let ts = if remote_access == "tailscale" {
                self.store
                    .setting("tailscale_origin")
                    .map_err(|e| e.to_string())?
                    .filter(|s| !s.is_empty())
            } else {
                None
            };
            let lan_tls = if remote_access == "lan_https" {
                self.lan_https_origin()
            } else {
                None
            };
            let target = ts
                .or(lan_tls)
                .unwrap_or_else(|| self.local_origin.lock().expect("local origin lock").clone());
            self.set_origin(&target)?;
        }
        Ok(())
    }

    /// The origin an app's pages are served from. In a sandbox, the app
    /// label carries the sandbox ID: `chores--sb1.apps.localhost:8787`.
    pub fn app_origin(&self, app_id: &str) -> String {
        let origin = self.origin();
        crate::hosts::app_origin(
            &origin,
            app_id,
            self.sandbox.as_deref(),
            self.flat_app_hosts(),
        )
    }

    /// Like [`app_origin`], but when a browser reaches the hub over this
    /// Homestead's own Home Wi-Fi `.local` mDNS hostname or the active LAN
    /// HTTPS hostname, returns the matching isolated app origin.
    pub fn app_origin_for_host(&self, app_id: &str, request_host: Option<&str>) -> String {
        if let Some(raw_host) = request_host {
            let (host_only, validated_port) = match raw_host.split_once(':') {
                Some((h, p)) => match p.parse::<u16>() {
                    Ok(port) => (h, Some(port)),
                    Err(_) => return self.app_origin(app_id),
                },
                None => (raw_host, None),
            };
            let canonical_host = match validated_port {
                Some(port) => format!("{host_only}:{port}"),
                None => host_only.to_string(),
            };
            if let Some(lan_tls_host) = self.lan_https.active_host() {
                if host_only.eq_ignore_ascii_case(&lan_tls_host)
                    && matches!(crate::hosts::classify(&canonical_host), crate::hosts::Host::Hub)
                {
                    let flat = host_only.to_ascii_lowercase().ends_with(".local");
                    return crate::hosts::app_origin(
                        &format!("https://{canonical_host}"),
                        app_id,
                        self.sandbox.as_deref(),
                        flat,
                    );
                }
            }
            let expected_mdns = crate::lan::mdns_host(self);
            if host_only.eq_ignore_ascii_case(&expected_mdns)
                && matches!(crate::hosts::classify(&canonical_host), crate::hosts::Host::Hub)
            {
                return crate::hosts::app_origin(
                    &format!("http://{canonical_host}"),
                    app_id,
                    self.sandbox.as_deref(),
                    true,
                );
            }
            // When a phone opens the hub via direct LAN IP (e.g. http://192.168.1.42:8787)
            // while hub.origin() is still http://localhost:..., never point the phone at
            // localhost — route apps via the mDNS hostname on the same port instead.
            if let Ok(ip) = host_only.parse::<std::net::Ipv4Addr>() {
                if (ip.is_private() || ip.is_link_local())
                    && self.origin().starts_with("http://localhost")
                    && !expected_mdns.is_empty()
                {
                    let mdns_host = match validated_port {
                        Some(port) => format!("{expected_mdns}:{port}"),
                        None => expected_mdns,
                    };
                    return crate::hosts::app_origin(
                        &format!("http://{mdns_host}"),
                        app_id,
                        self.sandbox.as_deref(),
                        true,
                    );
                }
            }
        }
        self.app_origin(app_id)
    }

    /// Like [`app_origin_for_host`], but never rewrites to a `.local` or LAN
    /// origin when the request arrived through the remote front door.
    pub fn app_origin_for_headers(&self, app_id: &str, headers: &HeaderMap) -> String {
        if headers.get("x-homestead-via-front-door").is_some() {
            return self.app_origin(app_id);
        }
        let req_host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
        self.app_origin_for_host(app_id, req_host)
    }

    /// Whether app pages use flat names (`chores--ellis.example.com`), as
    /// they do behind Cloudflare.
    pub fn flat_app_hosts(&self) -> bool {
        self.flat_hosts.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_flat_app_hosts(&self, flat: bool) {
        self.flat_hosts
            .store(flat, std::sync::atomic::Ordering::Relaxed);
    }

    /// For tests: fetch app descriptions from `http://127.0.0.1`.
    pub fn allow_local_app_documents(&self) {
        self.local_documents
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn local_app_documents(&self) -> bool {
        self.local_documents
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Determines whether cookies for this request should use `__Host-` + `Secure`.
    /// Uses per-request transport headers so plain HTTP Home Wi-Fi pairing/invites
    /// still work even when an HTTPS remote origin is active.
    pub fn request_is_https(&self, headers: &HeaderMap) -> bool {
        if headers.get("x-homestead-via-https").is_some()
            || headers.get("x-homestead-via-front-door").is_some()
        {
            return true;
        }
        if let Some(raw_host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
            let host = raw_host
                .split(':')
                .next()
                .unwrap_or(raw_host)
                .trim_matches(['[', ']'])
                .to_ascii_lowercase();
            let is_plain_local = host == "localhost"
                || host == "127.0.0.1"
                || host == "::1"
                || host.ends_with(".local")
                || host
                    .parse::<std::net::Ipv4Addr>()
                    .is_ok_and(|ip| ip.is_private() || ip.is_loopback() || ip.is_link_local());
            if is_plain_local {
                return false;
            }
        }
        self.origin().starts_with("https://")
    }

    /// `Set-Cookie` for a session token, or to clear it.
    pub fn session_cookie(&self, token: Option<&str>, max_age: i64) -> String {
        self.session_cookie_with_https(self.origin().starts_with("https://"), token, max_age)
    }

    pub fn session_cookie_for_headers(
        &self,
        headers: &HeaderMap,
        token: Option<&str>,
        max_age: i64,
    ) -> String {
        self.session_cookie_with_https(self.request_is_https(headers), token, max_age)
    }

    fn session_cookie_with_https(
        &self,
        is_https: bool,
        token: Option<&str>,
        max_age: i64,
    ) -> String {
        let secure = if is_https { "; Secure" } else { "" };
        // A sandbox's cookie stays under its own path, apart from the real one.
        let path = match &self.sandbox {
            Some(sid) => format!("/sandboxes/{sid}"),
            None => "/".to_string(),
        };
        // On HTTPS real Homestead origins (Path=/, Secure, no Domain), use the
        // `__Host-` prefix so sibling subdomains on shared relays cannot toss cookies.
        let name = if is_https && self.sandbox.is_none() {
            HOST_COOKIE
        } else {
            COOKIE
        };
        let (value, age) = match token {
            Some(t) => (t, max_age),
            None => ("", 0),
        };
        format!("{name}={value}; Path={path}; HttpOnly; SameSite=Lax; Max-Age={age}{secure}")
    }
}

/// A JSON response that also sets (or clears) the session cookie, inferring
/// HTTPS vs plain HTTP from the incoming request headers.
pub(crate) fn with_cookie_for_headers(
    hub: &Hub,
    headers: &HeaderMap,
    value: &impl serde::Serialize,
    token: Option<&str>,
    max_age: i64,
) -> ApiResult {
    let is_https = hub.request_is_https(headers);
    let mut res = ok_json(value)?;
    if let Ok(v) =
        axum::http::HeaderValue::from_str(&hub.session_cookie_with_https(is_https, token, max_age))
    {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    if token.is_none() && is_https {
        // Also clear any legacy non-prefixed cookie on sign-out.
        let legacy = format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0; Secure");
        if let Ok(v) = axum::http::HeaderValue::from_str(&legacy) {
            res.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    Ok(res)
}

/// A JSON response that also sets (or clears) the session cookie.
#[allow(dead_code)]
pub(crate) fn with_cookie(
    hub: &Hub,
    value: &impl serde::Serialize,
    token: Option<&str>,
    max_age: i64,
) -> ApiResult {
    let mut res = ok_json(value)?;
    if let Ok(v) = axum::http::HeaderValue::from_str(&hub.session_cookie(token, max_age)) {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    if token.is_none() && hub.origin().starts_with("https://") {
        // Also clear any legacy non-prefixed cookie on sign-out.
        let legacy = format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0; Secure");
        if let Ok(v) = axum::http::HeaderValue::from_str(&legacy) {
            res.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    Ok(res)
}

fn wants_cookie(body: &Value) -> bool {
    body.get("set_cookie")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Extracts the signed-in caller, or answers 401.
pub struct Auth(pub Principal);

impl FromRequestParts<AppState> for Auth {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, hub: &AppState) -> Result<Self, ApiError> {
        if parts.method == axum::http::Method::GET || parts.method == axum::http::Method::HEAD {
            require_read(hub, &parts.headers).map(Auth)
        } else {
            require(hub, &parts.headers).map(Auth)
        }
    }
}

/// The person themself, or an admin.
fn self_or_admin(who: &Principal, person_id: &str) -> Result<(), ApiError> {
    match who {
        Principal::Person { id, .. } if id == person_id => Ok(()),
        _ if who.is_admin() => Ok(()),
        _ => Err(ApiError(Error::PermissionDenied(
            "only that person or an admin can do this".into(),
        ))),
    }
}

fn field<'a>(body: &'a Value, name: &str) -> Result<&'a str, ApiError> {
    body.get(name)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ApiError(Error::invalid(format!("{name} is required"))))
}

fn credential<T: serde::de::DeserializeOwned>(body: &Value) -> Result<T, ApiError> {
    let raw = body
        .get("credential")
        .cloned()
        .ok_or_else(|| ApiError(Error::invalid("credential is required")))?;
    serde_json::from_value(raw)
        .map_err(|e| ApiError(Error::invalid(format!("credential is not valid: {e}"))))
}

fn passkey_failed(e: impl std::fmt::Display) -> ApiError {
    ApiError(Error::Unauthenticated(format!(
        "the passkey didn't check out: {e}"
    )))
}

/// Passkeys are bound to a stable handle per person, as a UUID.
fn user_uuid(hub: &Hub, person: &str) -> Result<Uuid, ApiError> {
    let handle = hub.store.passkey_handle(person)?;
    let hex = &hash_secret(&handle)[..32];
    let n = u128::from_str_radix(hex, 16).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    Ok(Uuid::from_u128(n))
}

fn stored_passkeys(hub: &Hub, person: &str) -> Result<Vec<(String, WebauthnPasskey)>, ApiError> {
    hub.store
        .passkeys(person)?
        .into_iter()
        .map(|p| {
            serde_json::from_str(&p.data)
                .map(|pk| (p.id, pk))
                .map_err(|e| {
                    ApiError(Error::Internal(format!(
                        "stored passkey is unreadable: {e}"
                    )))
                })
        })
        .collect()
}

pub async fn get_homestead(State(hub): State<AppState>, headers: HeaderMap) -> ApiResult {
    let via_front_door = headers.get("x-homestead-via-front-door").is_some();
    let is_admin = require_read(&hub, &headers)
        .ok()
        .is_some_and(|w| w.is_admin());
    let mut v = homestead_json(&hub)?;
    if via_front_door && !is_admin {
        // Strip internal LAN/Tailscale/relay topology details from anonymous Internet callers.
        v["local_sign_in"] = false.into();
        if let Some(obj) = v.as_object_mut() {
            obj.remove("lan_ip");
            obj.remove("lan_origin");
            obj.remove("lan_ip_origin");
            obj.remove("lan_https_origin");
            obj.remove("lan_https");
            obj.remove("tailscale_origin");
            if let Some(fd) = obj.get_mut("front_door").and_then(Value::as_object_mut) {
                let origin = fd.get("origin").cloned().unwrap_or(Value::Null);
                let state = fd
                    .get("status")
                    .and_then(|s| s.get("state"))
                    .cloned()
                    .unwrap_or_else(|| json!("off"));
                *fd = serde_json::Map::new();
                fd.insert("origin".into(), origin);
                fd.insert("status".into(), json!({ "state": state }));
            }
        }
    }
    ok_json(v)
}

/// Who can reach this Homestead: `local` (home network only), `lan_https`
/// (trusted HTTPS on home Wi-Fi), `tailscale`, or `relay` (the front door).
pub const REMOTE_ACCESS: &[&str] = &["local", "lan_https", "tailscale", "relay"];

fn homestead_json(hub: &Hub) -> Result<Value, ApiError> {
    let mut v = json!({
        "path": "homestead",
        "display_name": hub.store.setting("homestead_name")?,
        "emblem": hub.store.homestead_emblem()?,
        "accent_color": hub.store.homestead_accent_color()?,
        "setup_complete": !hub.store.needs_setup()?,
        "remote_access": hub.store.setting("remote_access")?.unwrap_or_else(|| "local".into()),
        "bundle_public_key": hub.store.bundle_public_key()?,
        "local_sign_in": hub.local_key.is_some(),
        "front_door": match crate::frontdoor::Settings::load(hub)? {
            Some(s) => {
                let mut v = json!({"relay": s.relay, "name": s.name, "domain": s.domain, "certificates": s.certificates, "fingerprint": s.fingerprint, "origin": s.origin()});
                if let Some(caa) = crate::frontdoor::caa_record_for(hub) {
                    v["caa_record"] = caa.into();
                }
                let status = hub.front_door.status();
                v["status"] = if status.is_null() { json!({"state": "off"}) } else { status };
                v
            }
            None => Value::Null,
        },
        "lan_https": match crate::lan_https::Settings::load(hub)? {
            Some(s) => {
                let origin = hub.lan_https.active_origin().unwrap_or_else(|| s.origin());
                json!({
                    "mode": s.mode,
                    "host": s.host,
                    "port": hub.lan_https.bound_port().unwrap_or(s.port),
                    "origin": origin,
                    "certificates": s.certificates,
                    "status": hub.lan_https.status(),
                })
            }
            None => Value::Null,
        },
    });
    if let Some(lan_origin) = hub.lan_origin() {
        v["lan_origin"] = lan_origin.into();
    }
    if let Some(lan_ip_origin) = hub.lan_ip_origin() {
        v["lan_ip_origin"] = lan_ip_origin.into();
    }
    if let Some(lan_https_origin) = hub.lan_https_origin() {
        v["lan_https_origin"] = lan_https_origin.into();
    }
    if let Some(lan_ip) = hub.lan_ip() {
        v["lan_ip"] = lan_ip.into();
    }
    if let Some(ts) = hub
        .store
        .setting("tailscale_origin")?
        .filter(|s| !s.is_empty())
    {
        v["tailscale_origin"] = ts.into();
    }
    Ok(v)
}

/// `PATCH /v1/homestead`: rename it, personalize emblem/accent color, or change who can reach it (admins).
pub async fn update_homestead(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;

    // Validate all supplied fields before writing so invalid requests never partially mutate settings.
    let next_name = match body.get("display_name") {
        None => None,
        Some(v) => {
            let name = v
                .as_str()
                .ok_or_else(|| ApiError(Error::invalid("display_name must be a string")))?
                .trim();
            if name.is_empty() || name.len() > 80 {
                return Err(ApiError(Error::invalid(
                    "display_name must be 1-80 characters",
                )));
            }
            Some(name.to_string())
        }
    };
    let next_emblem = match body.get("emblem") {
        None => None,
        Some(v) => {
            let raw = v
                .as_str()
                .ok_or_else(|| ApiError(Error::invalid("emblem must be a string")))?;
            Some(homestead_core::validate_emblem(raw)?)
        }
    };
    let next_accent = match body.get("accent_color") {
        None => None,
        Some(v) => {
            let raw = v
                .as_str()
                .ok_or_else(|| ApiError(Error::invalid("accent_color must be a string")))?;
            Some(homestead_core::validate_accent_color(raw)?)
        }
    };

    if let Some(name) = next_name {
        hub.store.put_setting("homestead_name", &name)?;
    }
    if let Some(emblem) = next_emblem {
        hub.store.put_setting("homestead_emblem", emblem)?;
    }
    if let Some(accent) = next_accent {
        hub.store.put_setting("homestead_accent_color", accent)?;
    }
    if next_emblem.is_some() || next_accent.is_some() {
        let emblem = hub.store.homestead_emblem()?;
        let accent = hub.store.homestead_accent_color()?;
        hub.store.log_auth(
            &who.path(),
            "homestead.appearance.update",
            &format!("{emblem} {accent}"),
        )?;
    }

    if let Some(fd) = body.get("front_door") {
        if fd.is_null() {
            hub.store.put_setting("front_door", "")?;
        } else {
            let s: crate::frontdoor::Settings = serde_json::from_value(fd.clone())
                .map_err(|e| ApiError(Error::invalid(format!("front_door: {e}"))))?;
            let s = s.validate()?;
            hub.store.put_setting(
                "front_door",
                &serde_json::to_string(&s).map_err(|e| ApiError(Error::Internal(e.to_string())))?,
            )?;
            hub.store
                .log_auth(&who.path(), "front_door.update", &s.origin())?;
        }
    }
    if let Some(access) = body.get("remote_access").and_then(Value::as_str) {
        if !REMOTE_ACCESS.contains(&access) {
            return Err(ApiError(Error::invalid(
                "remote_access must be local, tailscale or relay",
            )));
        }
        if access == "relay"
            && body.get("front_door").is_none()
            && crate::frontdoor::Settings::load(&hub)?.is_none()
        {
            return Err(ApiError(Error::invalid(
                "set up the front door first: front_door needs relay and name",
            )));
        }
        hub.store.put_setting("remote_access", access)?;
        hub.store
            .log_auth(&who.path(), "remote_access.update", access)?;
    }
    if (body.get("front_door").is_some() || body.get("remote_access").is_some())
        && hub.has_front_door_runtime()
    {
        hub.apply_front_door()
            .map_err(|e| ApiError(Error::Internal(e)))?;
    }
    ok_json(homestead_json(&hub)?)
}

/// `GET /v1/homestead/onboarding-events`: active sessions & invite claim status (admins).
pub async fn onboarding_events(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    ok_json(hub.store.onboarding_events()?)
}

/// `GET /v1/homestead/nav`: lightweight household branding, caller role, and
/// launchable apps for the in-app navigation bar (`sdk/js/homestead.js`).
/// Accepts both person sessions and app page tokens (which act for a person).
pub async fn nav(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
) -> ApiResult {
    let role = match &who {
        Principal::Person { role, .. } => *role,
        Principal::App {
            person: Some((_, role)),
            ..
        } => *role,
        Principal::Share { .. } => Role::Guest,
        Principal::App { person: None, .. } => {
            return Err(ApiError(Error::PermissionDenied(
                "app tokens without a signed-in person cannot read household nav".into(),
            )));
        }
    };
    let mut apps = Vec::new();
    if role != Role::Guest {
        for a in hub.store.apps()? {
            if a.version.is_some() {
                let v = app_json(&hub, &a, false, &headers)?;
                if v["has_pages"].as_bool().unwrap_or(false) {
                    apps.push(json!({
                        "id": a.id,
                        "display_name": a.display_name,
                        "url": v["url"],
                        "description": v.get("description").cloned().unwrap_or(Value::Null),
                    }));
                }
            }
        }
    }
    let role_str = match role {
        Role::Admin => "admin",
        Role::Member => "member",
        Role::Guest => "guest",
    };
    ok_json(json!({
        "display_name": hub.store.setting("homestead_name")?,
        "emblem": hub.store.homestead_emblem()?,
        "accent_color": hub.store.homestead_accent_color()?,
        "role": role_str,
        "apps": apps,
    }))
}

/// `GET /v1/homestead/stats`: counts for the overview (admins).
pub async fn stats(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let mut collections = serde_json::Map::new();
    for c in hub.store.collections()? {
        collections.insert(c.name.clone(), hub.store.count(&c.name)?.into());
    }
    let pending_approvals = hub
        .store
        .app_approvals(Some("pending"))
        .map(|v| v.len())
        .unwrap_or(0);
    ok_json(json!({
        "collections": collections,
        "apps": hub.store.apps()?.len(),
        "open_proposals": hub.store.proposals(Some("open"), None)?.len(),
        "pending_app_approvals": pending_approvals,
        "files": hub.store.blobs(None, 1000)?.len(),
    }))
}

/// `POST /v1/sessions:localSignIn {key, person}`: the desktop app, on the
/// same computer, signs in an admin with the key the hub keeps beside its
/// database. Only accepted over loopback.
fn local_sign_in(
    hub: &Hub,
    headers: &HeaderMap,
    peer_is_loopback: bool,
    body: &Value,
) -> ApiResult {
    hub.limiter.check("local-sign-in", 20, TEN_MINUTES)?;
    let Some(expected) = &hub.local_key else {
        return Err(ApiError(Error::FailedPrecondition(
            "this hub has no local sign-in".into(),
        )));
    };
    if !peer_is_loopback {
        return Err(ApiError(Error::PermissionDenied(
            "local sign-in only works on this computer".into(),
        )));
    }
    if hash_secret(field(body, "key")?) != hash_secret(expected) {
        return Err(ApiError(Error::PermissionDenied(
            "that key isn't right".into(),
        )));
    }
    // Without a person, the first admin.
    let person = match body.get("person").and_then(Value::as_str) {
        Some(p) => p.to_string(),
        None => hub
            .store
            .list(
                "people",
                &homestead_core::ListParams {
                    filter: Some(r#"role == "admin""#.into()),
                    order_by: Some("create_time".into()),
                    max_page_size: Some(1),
                    ..Default::default()
                },
            )?
            .results
            .first()
            .map(|r| r.id.clone())
            .ok_or_else(|| {
                ApiError(Error::FailedPrecondition(
                    "set up your Homestead first".into(),
                ))
            })?,
    };
    let pid = person.strip_prefix("people/").unwrap_or(&person);
    let record = hub.store.get("people", pid)?;
    if record.data.get("role").and_then(Value::as_str) != Some("admin")
        || record.delete_time.is_some()
    {
        return Err(ApiError(Error::PermissionDenied(
            "local sign-in is for admins".into(),
        )));
    }
    let session = hub
        .store
        .start_session(&format!("people/{pid}"), Some("This computer"))?;
    hub.store.log_auth(
        &format!("people/{pid}"),
        "session.start_local",
        &format!("people/{pid}"),
    )?;
    let token = session.token.clone();
    with_cookie_for_headers(
        hub,
        headers,
        &session,
        Some(&token),
        homestead_core::auth::SESSION_SECONDS,
    )
}

pub async fn get_session(
    State(hub): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    if id != "current" {
        return Err(ApiError(Error::NotFound(
            "only sessions/current can be read".into(),
        )));
    }
    let who = require(&hub, &headers)?;
    let body = match &who {
        Principal::Person { id, role } => {
            let mut v = json!({
                "principal": who.path(),
                "role": role,
                "via_front_door": headers.get("x-homestead-via-front-door").is_some(),
            });
            if let Ok(rec) = hub.store.get("people", id) {
                if let Some(name) = rec.data.get("display_name").and_then(Value::as_str) {
                    v["display_name"] = name.into();
                }
            }
            if let Some(until) =
                raw_token(&headers).and_then(|t| hub.front_door_policy.step_up_until(t))
            {
                v["step_up_until"] = until.into();
            }
            v
        }
        Principal::App {
            scopes,
            extensions,
            person,
            ..
        } => {
            let mut v = json!({
                "principal": who.path(),
                "scopes": scopes,
                "extensions": extensions,
                "acting_for": person.as_ref().map(|(p, _)| format!("people/{p}")),
            });
            if let Some((pid, role)) = person {
                v["acting_for_role"] = json!(role);
                if let Ok(rec) = hub.store.get("people", pid) {
                    if let Some(name) = rec.data.get("display_name").and_then(Value::as_str) {
                        v["acting_for_display_name"] = name.into();
                    }
                }
            }
            if let Some(standing) = crate::appclients::standing(&hub, &who) {
                v["household_approval"] = standing;
            }
            v
        }
        Principal::Share { share, .. } => {
            json!({"principal": who.path(), "share": format!("shares/{share}")})
        }
    };
    ok_json(body)
}

/// Collection-level custom methods: `homestead:setup` and `sessions:*`.
pub(crate) fn collection_method(
    hub: &Hub,
    headers: &HeaderMap,
    collection: &str,
    method: &str,
    body: Value,
) -> ApiResult {
    let ip = client_ip(headers);
    let via_front_door = headers.get("x-homestead-via-front-door").is_some();
    match (collection, method) {
        ("homestead", "setup") => setup(hub, headers, ip, &body),
        ("sessions", "startPasskeySignIn") => {
            let person = body
                .get("person")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if let Some(person) = person {
                hub.limiter
                    .check(&format!("signin:{ip}:{person}"), 10, TEN_MINUTES)?;
                hub.limiter
                    .check(&format!("signin-global:{person}"), 200, TEN_MINUTES)?;
                let passkeys: Vec<_> = match stored_passkeys(hub, &person) {
                    Ok(list) => list.into_iter().map(|(_, pk)| pk).collect(),
                    Err(_) if via_front_door => {
                        return Err(ApiError(Error::FailedPrecondition(
                            "couldn't start passkey sign-in; tap Sign in with a passkey instead"
                                .into(),
                        )));
                    }
                    Err(e) => return Err(e),
                };
                if passkeys.is_empty() {
                    if via_front_door {
                        return Err(ApiError(Error::FailedPrecondition(
                            "couldn't start passkey sign-in; tap Sign in with a passkey instead"
                                .into(),
                        )));
                    }
                    return Err(ApiError(Error::FailedPrecondition(format!(
                        "{person} has no passkey yet"
                    ))));
                }
                let (options, state) = hub
                    .webauthn()
                    .start_passkey_authentication(&passkeys)
                    .map_err(passkey_failed)?;
                let ceremony_id = hub.start_ceremony(Ceremony::SignIn { person, state });
                ok_json(json!({"ceremony_id": ceremony_id, "options": options}))
            } else {
                hub.limiter
                    .check(&format!("signin-discoverable:{ip}"), 20, TEN_MINUTES)?;
                hub.limiter
                    .check("signin-discoverable-global", 300, TEN_MINUTES)?;
                let (options, state) = hub
                    .webauthn()
                    .start_discoverable_authentication()
                    .map_err(passkey_failed)?;
                let ceremony_id = hub.start_ceremony(Ceremony::DiscoverableSignIn { state });
                ok_json(json!({"ceremony_id": ceremony_id, "options": options}))
            }
        }
        ("sessions", "finishPasskeySignIn") => {
            let ceremony = hub.take_ceremony(field(&body, "ceremony_id")?)?;
            let cred: PublicKeyCredential = credential(&body)?;
            let (person, result) = match ceremony {
                Ceremony::SignIn { person, state } => {
                    let result = match hub.webauthn().finish_passkey_authentication(&cred, &state) {
                        Ok(r) => r,
                        Err(e) => {
                            hub.store.log_auth(&person, "session.fail", &person)?;
                            return Err(passkey_failed(e));
                        }
                    };
                    (person, result)
                }
                Ceremony::DiscoverableSignIn { state } => {
                    let (user_unique_id, cred_id) = hub
                        .webauthn()
                        .identify_discoverable_authentication(&cred)
                        .map_err(passkey_failed)?;
                    let person = hub
                        .store
                        .all_passkey_users()?
                        .into_iter()
                        .find(|(_, handle)| {
                            let hex = &hash_secret(handle)[..32];
                            u128::from_str_radix(hex, 16)
                                .ok()
                                .map(Uuid::from_u128)
                                == Some(user_unique_id)
                        })
                        .map(|(p, _)| p)
                        .ok_or_else(|| {
                            ApiError(Error::Unauthenticated(
                                "that passkey isn't recognized by this Homestead".into(),
                            ))
                        })?;
                    let keys: Vec<DiscoverableKey> = stored_passkeys(hub, &person)?
                        .into_iter()
                        .filter(|(_, pk)| pk.cred_id().as_slice() == cred_id)
                        .map(|(_, pk)| DiscoverableKey::from(&pk))
                        .collect();
                    if keys.is_empty() {
                        hub.store.log_auth(&person, "session.fail", &person)?;
                        return Err(ApiError(Error::Unauthenticated(
                            "that passkey is no longer registered".into(),
                        )));
                    }
                    let result = match hub
                        .webauthn()
                        .finish_discoverable_authentication(&cred, state, &keys)
                    {
                        Ok(r) => r,
                        Err(e) => {
                            hub.store.log_auth(&person, "session.fail", &person)?;
                            return Err(passkey_failed(e));
                        }
                    };
                    (person, result)
                }
                Ceremony::Register { .. } | Ceremony::StepUp { .. } => {
                    return Err(ApiError(Error::invalid("that request wasn't a sign-in")));
                }
            };
            for (id, mut pk) in stored_passkeys(hub, &person)? {
                if pk.update_credential(&result).is_some() {
                    let data = serde_json::to_string(&pk)
                        .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
                    hub.store.touch_passkey(&person, &id, &data)?;
                }
            }
            let device = body.get("device_name").and_then(Value::as_str);
            let session = hub.store.start_session(&person, device)?;
            hub.front_door_policy.grant_step_up(&session.token);
            hub.store.log_auth(&person, "session.start", &person)?;
            if wants_cookie(&body) {
                let token = session.token.clone();
                return with_cookie_for_headers(
                    hub,
                    headers,
                    &session,
                    Some(&token),
                    homestead_core::auth::SESSION_SECONDS,
                );
            }
            ok_json(session)
        }
        ("sessions", "startStepUp") => {
            let who = require(hub, headers)?;
            let Principal::Person { .. } = who else {
                return Err(ApiError(Error::PermissionDenied(
                    "only signed-in people can confirm with a passkey".into(),
                )));
            };
            let raw = raw_token(headers)
                .ok_or_else(|| ApiError(Error::Unauthenticated("sign in first".into())))?;
            let person = who.path();
            hub.limiter
                .check(&format!("stepup:{ip}:{person}"), 15, TEN_MINUTES)?;
            let passkeys: Vec<_> = stored_passkeys(hub, &person)?
                .into_iter()
                .map(|(_, pk)| pk)
                .collect();
            if passkeys.is_empty() {
                return Err(ApiError(Error::FailedPrecondition(
                    "register a passkey first to confirm sensitive actions remotely".into(),
                )));
            }
            let (options, state) = hub
                .webauthn()
                .start_passkey_authentication(&passkeys)
                .map_err(passkey_failed)?;
            let ceremony_id = hub.start_ceremony(Ceremony::StepUp {
                person,
                token_hash: hash_secret(raw),
                state,
            });
            ok_json(json!({"ceremony_id": ceremony_id, "options": options}))
        }
        ("sessions", "finishStepUp") => {
            let who = require(hub, headers)?;
            let raw = raw_token(headers)
                .ok_or_else(|| ApiError(Error::Unauthenticated("sign in first".into())))?;
            let ceremony = hub.take_ceremony(field(&body, "ceremony_id")?)?;
            let Ceremony::StepUp {
                person,
                token_hash,
                state,
            } = ceremony
            else {
                return Err(ApiError(Error::invalid(
                    "that request wasn't a passkey confirmation",
                )));
            };
            if person != who.path() || token_hash != hash_secret(raw) {
                return Err(ApiError(Error::PermissionDenied(
                    "passkey confirmation does not match this session".into(),
                )));
            }
            let cred: PublicKeyCredential = credential(&body)?;
            let result = match hub.webauthn().finish_passkey_authentication(&cred, &state) {
                Ok(r) => r,
                Err(e) => {
                    hub.store.log_auth(&person, "session.step_up_fail", &person)?;
                    return Err(passkey_failed(e));
                }
            };
            for (id, mut pk) in stored_passkeys(hub, &person)? {
                if pk.update_credential(&result).is_some() {
                    let data = serde_json::to_string(&pk)
                        .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
                    hub.store.touch_passkey(&person, &id, &data)?;
                }
            }
            let until = hub.front_door_policy.grant_step_up(raw);
            hub.store.log_auth(&person, "session.step_up", &person)?;
            ok_json(json!({ "ok": true, "step_up_until": until }))
        }
        ("sessions", "recover") => crate::backups::recover(hub, headers, ip, via_front_door, &body),
        ("sessions", "localSignIn") => {
            let loopback = headers
                .get("x-homestead-peer")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|ip| ip == "loopback");
            local_sign_in(hub, headers, loopback, &body)
        }
        ("sessions", "signOut") => {
            if bearer(headers).is_none() && cookie(headers).is_some() {
                require(hub, headers)?;
            }
            let token = bearer(headers)
                .or_else(|| cookie(headers))
                .ok_or_else(|| ApiError(Error::Unauthenticated("sign in first".into())))?;
            let who = hub.store.authenticate(token)?;
            hub.front_door_policy.clear_step_up(token);
            hub.store.revoke_token(token)?;
            hub.store
                .log_auth(&who.path(), "session.end", &who.path())?;
            with_cookie_for_headers(hub, headers, &json!({}), None, 0)
        }
        (c, m) => Err(ApiError(Error::NotFound(format!(
            "no method named {c}:{m}"
        )))),
    }
}

fn setup(hub: &Hub, headers: &HeaderMap, client_ip: &str, body: &Value) -> ApiResult {
    hub.limiter
        .check(&format!("setup:{client_ip}"), 10, TEN_MINUTES)?;
    hub.limiter.check("setup-global", 100, TEN_MINUTES)?;
    let code = field(body, "setup_code")?;
    {
        let guard = hub.setup_code.lock().expect("setup lock");
        match guard.as_deref() {
            Some(expected) if hash_secret(expected) == hash_secret(code) => {}
            _ => {
                return Err(ApiError(Error::PermissionDenied(
                    "that setup code isn't right".into(),
                )))
            }
        }
    }
    let homestead_name = body
        .get("homestead_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Homestead");
    let next_emblem = match body.get("emblem") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let raw = v
                .as_str()
                .ok_or_else(|| ApiError(Error::invalid("emblem must be a string")))?;
            Some(homestead_core::validate_emblem(raw)?)
        }
    };
    let next_accent = match body.get("accent_color") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let raw = v
                .as_str()
                .ok_or_else(|| ApiError(Error::invalid("accent_color must be a string")))?;
            Some(homestead_core::validate_accent_color(raw)?)
        }
    };
    let token = hub.store.complete_setup(
        homestead_name,
        field(body, "admin_id")?,
        field(body, "display_name")?,
    )?;
    if let Some(emblem) = next_emblem {
        hub.store.put_setting("homestead_emblem", emblem)?;
    }
    if let Some(accent) = next_accent {
        hub.store.put_setting("homestead_accent_color", accent)?;
    }
    *hub.setup_code.lock().expect("setup lock") = None;
    hub.store
        .log_auth("setup", "homestead.setup", &token.principal)?;
    if wants_cookie(body) {
        let t = token.token.clone();
        return with_cookie_for_headers(
            hub,
            headers,
            &token,
            Some(&t),
            homestead_core::auth::SESSION_SECONDS,
        );
    }
    ok_json(token)
}

/// `people/{id}:{method}`.
pub(crate) fn person_method(
    hub: &Hub,
    who: &Principal,
    id: &str,
    method: &str,
    body: Value,
) -> ApiResult {
    let person = format!("people/{id}");
    match method {
        "startPasskeyRegistration" => {
            self_or_admin(who, id)?;
            let record = hub.store.get("people", id)?;
            let shown = record
                .data
                .get("display_name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string();
            let exclude: Vec<_> = stored_passkeys(hub, &person)?
                .iter()
                .map(|(_, pk)| pk.cred_id().clone())
                .collect();
            let (options, state) = hub
                .webauthn()
                .start_passkey_registration(
                    user_uuid(hub, &person)?,
                    id,
                    &shown,
                    Some(exclude).filter(|e| !e.is_empty()),
                )
                .map_err(passkey_failed)?;
            let display_name = body
                .get("display_name")
                .and_then(Value::as_str)
                .unwrap_or("Passkey")
                .to_string();
            let ceremony_id = hub.start_ceremony(Ceremony::Register {
                person,
                display_name,
                state,
            });
            ok_json(json!({"ceremony_id": ceremony_id, "options": options}))
        }
        "finishPasskeyRegistration" => {
            self_or_admin(who, id)?;
            let Ceremony::Register {
                person: started_for,
                display_name,
                state,
            } = hub.take_ceremony(field(&body, "ceremony_id")?)?
            else {
                return Err(ApiError(Error::invalid(
                    "that request wasn't a passkey registration",
                )));
            };
            if started_for != person {
                return Err(ApiError(Error::invalid(
                    "that request was for someone else",
                )));
            }
            let cred: RegisterPublicKeyCredential = credential(&body)?;
            let passkey = hub
                .webauthn()
                .finish_passkey_registration(&cred, &state)
                .map_err(passkey_failed)?;
            let data = serde_json::to_string(&passkey)
                .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
            let added = hub.store.add_passkey(&person, &display_name, &data)?;
            hub.store
                .log_auth(&who.path(), "passkey.add", &added.path)?;
            ok_json(added)
        }
        "revokeAllAccess" => {
            who.require_admin()?;
            hub.store.get("people", id)?;
            hub.store.revoke_all_access(&person)?;
            hub.store
                .log_auth(&who.path(), "access.revoke_all", &person)?;
            ok_json(json!({}))
        }
        other => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
    }
}

// Apps

fn app_json(
    hub: &Hub,
    app: &App,
    admin: bool,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    let manifest = hub.store.manifest(&app.id)?;
    let has_pages = manifest.as_ref().and_then(|m| m.pages.as_ref()).is_some();
    let description = manifest
        .as_ref()
        .map(|m| m.description.as_str())
        .unwrap_or("");
    let url = has_pages.then(|| format!("{}/", hub.app_origin_for_headers(&app.id, headers)));
    if admin {
        let mut out =
            serde_json::to_value(app).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        out["has_pages"] = has_pages.into();
        if !description.is_empty() {
            out["description"] = description.into();
        }
        if let Some(u) = url {
            out["url"] = u.into();
        }
        if let Some(schema) = hub.store.app_schema(&app.id, None)? {
            out["schema_version"] = schema.schema_version.into();
            out["collections"] = serde_json::to_value(&schema.collections)
                .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        } else if let Some(ref m) = manifest {
            if !m.collections.is_empty() {
                out["schema_version"] = m.schema_version.into();
                out["collections"] = serde_json::to_value(&m.collections)
                    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
            }
        }
        if let Some(ref m) = manifest {
            if let Some(ref rf) = m.remixed_from {
                out["remixed_from"] = serde_json::to_value(rf)
                    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
            }
        }
        if let Some(policy) = hub.store.app_access_policy(&app.id, None)? {
            out["access"] = serde_json::to_value(policy)
                .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        }
        if app.version.is_some() {
            if let Ok(status) = hub.store.app_disk_status(&app.id) {
                out["disk_path"] = status.disk_path.clone().into();
                out["disk_status"] = serde_json::to_value(&status)
                    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
            }
        }
        Ok(out)
    } else {
        let mut out = json!({
            "path": app.path,
            "id": app.id,
            "display_name": app.display_name,
            "has_pages": has_pages,
        });
        if !description.is_empty() {
            out["description"] = description.into();
        }
        if let Some(u) = url {
            out["url"] = u.into();
        }
        Ok(out)
    }
}

pub async fn list_apps(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
) -> ApiResult {
    if who.is_admin() {
        let results: Vec<Value> = hub
            .store
            .apps()?
            .iter()
            .map(|a| app_json(&hub, a, true, &headers))
            .collect::<Result<_, _>>()?;
        return ok_json(json!({"results": results}));
    }
    if matches!(
        who,
        Principal::Person {
            role: Role::Member,
            ..
        }
    ) {
        let mut results = Vec::new();
        for a in hub.store.apps()? {
            if a.version.is_some() {
                let v = app_json(&hub, &a, false, &headers)?;
                if v["has_pages"].as_bool().unwrap_or(false) {
                    results.push(v);
                }
            }
        }
        return ok_json(json!({"results": results}));
    }
    Err(ApiError(Error::PermissionDenied(
        "only household members can list apps".into(),
    )))
}

#[derive(Deserialize)]
pub struct IdQuery {
    id: Option<String>,
}

pub async fn create_app(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<IdQuery>,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let scopes: Vec<String> =
        serde_json::from_value(body.get("scopes").cloned().unwrap_or_default())
            .map_err(|_| ApiError(Error::invalid("scopes must be a list of strings")))?;
    let app = hub
        .store
        .create_app(q.id.as_deref(), field(&body, "display_name")?, scopes)?;
    hub.store.log_auth(&who.path(), "app.create", &app.path)?;
    ok_json(app)
}

#[derive(Deserialize)]
pub struct AuthorizeQuery {
    return_to: Option<String>,
}

pub async fn get_app(
    State(hub): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<AuthorizeQuery>,
) -> ApiResult {
    if let Some((app_id, "authorizePage")) = id.split_once(':') {
        let who = match require_read(&hub, &headers) {
            Ok(who) => who,
            Err(ApiError(Error::Unauthenticated(_))) if prefers_html_redirect(&headers) => {
                ids::validate(app_id)?;
                let return_path = safe_return_path(q.return_to.as_deref())?;
                let next = format!(
                    "/v1/apps/{app_id}:authorizePage?return_to={}",
                    percent_encode(&return_path)
                );
                return sign_in_redirect(&hub, &next);
            }
            Err(e) => return Err(e),
        };
        return authorize_page(&hub, &who, app_id, q.return_to.as_deref(), &headers);
    }
    let who = require_read(&hub, &headers)?;
    who.require_admin()?;
    match id.split_once(':') {
        None => ok_json(app_json(&hub, &hub.store.app(&id)?, true, &headers)?),
        Some((id, "exportData")) => ok_json(hub.store.export_app_data(id)?),
        Some((_, other)) => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
    }
}

pub async fn list_app_versions(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    ok_json(json!({"results": hub.store.app_versions(&id)?}))
}

/// `apps:previewInstall`: what an install would do, without doing it.
/// Allowed for admins and authenticated builder agents (`proposals:write` / `sandboxes:write`).
pub async fn preview_install(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    let allowed = who.is_admin()
        || matches!(
            who,
            Principal::App { scopes, person: None, .. }
            if scopes.iter().any(|s| s == "proposals:write" || s == "sandboxes:write")
        );
    if !allowed {
        return Err(ApiError(Error::PermissionDenied(
            "admins or builder tokens only".into(),
        )));
    }
    let files = homestead_core::app::decode_files(&crate::parse_json(&body)?)?;
    ok_json(hub.store.preview_install(&files)?)
}

/// `apps:install`: installs or upgrades an app from a bundle. Admins only;
/// agents propose installs instead.
pub async fn install(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let files = homestead_core::app::decode_files(&body)?;
    let resolutions: std::collections::HashMap<
        String,
        homestead_core::bindings::CollectionResolution,
    > = match body.get("collection_resolutions") {
        None | Some(Value::Null) => Default::default(),
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
            ApiError(Error::invalid(format!(
                "collection_resolutions isn't valid: {e}"
            )))
        })?,
    };
    let app = hub
        .store
        .install_app_with_resolutions(&files, &who.path(), &resolutions)?;
    crate::pages::refresh_app_ide_files(&hub, &app.id);
    hub.front_door.names_changed.notify_one();
    hub.store.log_auth(
        &who.path(),
        "app.install",
        &format!("{}@{}", app.path, app.version.clone().unwrap_or_default()),
    )?;
    ok_json(app)
}

#[derive(Deserialize)]
pub struct BindingsQuery {
    app: Option<String>,
    collection: Option<String>,
}

/// `GET /v1/bindings`: lists active app collection bindings (admins only).
pub async fn list_bindings(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<BindingsQuery>,
) -> ApiResult {
    who.require_admin()?;
    let app = q
        .app
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| s.strip_prefix("apps/").unwrap_or(s));
    let collection = q.collection.as_deref().filter(|s| !s.is_empty());
    ok_json(json!({"results": hub.store.bindings(app, collection)?}))
}

/// `POST /v1/bindings`: creates or updates an app collection binding (admins only).
pub async fn upsert_binding(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let input: homestead_core::bindings::NewBinding = serde_json::from_value(body)
        .map_err(|e| ApiError(Error::invalid(format!("binding isn't valid: {e}"))))?;
    let binding = hub.store.upsert_binding(input)?;
    hub.store
        .log_auth(&who.path(), "binding.upsert", &binding.path)?;
    ok_json(binding)
}

/// `DELETE /v1/bindings/{id}`: deletes an app collection binding (admins only).
pub async fn delete_binding(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    hub.store.delete_binding(&id)?;
    hub.store
        .log_auth(&who.path(), "binding.delete", &format!("bindings/{id}"))?;
    ok_json(json!({}))
}

pub async fn delete_app(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    hub.store.delete_app(&id)?;
    hub.store
        .log_auth(&who.path(), "app.delete", &format!("apps/{id}"))?;
    ok_json(json!({}))
}

fn authorize_page_action(
    hub: &Hub,
    who: &Principal,
    id: &str,
    method: &str,
) -> std::result::Result<(), ApiError> {
    let Principal::App {
        id: app,
        person: Some((_, role)),
        ..
    } = who
    else {
        return Err(ApiError(Error::PermissionDenied(format!(
            "only an app's own page may call apps/{id}:{method}"
        ))));
    };
    if app != id {
        return Err(ApiError(Error::PermissionDenied(format!(
            "{} can't call apps/{id}:{method}",
            who.path()
        ))));
    }
    if *role == Role::Guest {
        return Err(ApiError(Error::PermissionDenied(
            "guests can't use app pages".into(),
        )));
    }
    hub.store.app(id)?;
    if hub.store.manifest(id)?.is_none() {
        return Err(ApiError(Error::PermissionDenied(format!(
            "apps/{id} isn't an installed bundled app"
        ))));
    }
    Ok(())
}

pub async fn app_method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    // An app's own page may run its `from_pages` handlers or publish declared
    // surfaces for the person signed in; an app itself (or an admin) may sync
    // its schema; everything else here is for admins.
    let page_person = match (&who, id_method.split_once(':')) {
        (
            Principal::App {
                id: app,
                person: Some(p),
                ..
            },
            Some((id, "runHandler")),
        ) if app == id => Some(p.clone()),
        (_, Some((id, "publishSurface"))) => {
            authorize_page_action(&hub, &who, id, "publishSurface")?;
            None
        }
        (_, Some((id, "syncSchema"))) => {
            authorize_sync_schema(&hub, &who, id)?;
            None
        }
        (_, Some((id, "inviteGuest"))) => {
            authorize_invite_guest(&hub, &who, id)?;
            None
        }
        _ => {
            who.require_admin()?;
            None
        }
    };
    let body = crate::parse_json(&body)?;
    match id_method.split_once(':') {
        Some((id, "runHandler")) => {
            let handler = field(&body, "handler")?.to_string();
            let input = body.get("input").cloned().unwrap_or(Value::Null);
            let (hub2, id2) = (hub.clone(), id.to_string());
            let mut event = json!({"type": "call", "input": input});
            if let Some((p, _)) = &page_person {
                event["person"] = format!("people/{p}").into();
            }
            let run = tokio::task::spawn_blocking(move || {
                crate::runtime::run_handler_as(&hub2, &id2, &handler, event, page_person)
            })
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
            ok_json(run)
        }
        Some((_, "publishSurface")) => {
            let surface = field(&body, "surface")?;
            ok_json(crate::surfaces::publish_from_app(&hub, &who, surface, &body)?)
        }
        Some((id, "syncSchema")) => {
            let res = sync_schema(&hub, &who, id, &body)?;
            crate::pages::refresh_app_ide_files(&hub, id);
            Ok(res)
        }
        Some((id, "inviteGuest")) => invite_guest(&hub, &who, id, &body),
        Some((id, "previewSyncFromDisk")) => ok_json(hub.store.preview_sync_from_disk(id)?),
        Some((id, "syncFromDisk")) => {
            let resolutions: std::collections::HashMap<
                String,
                homestead_core::bindings::CollectionResolution,
            > = match body.get("collection_resolutions") {
                None | Some(Value::Null) => Default::default(),
                Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
                    ApiError(Error::invalid(format!(
                        "collection_resolutions isn't valid: {e}"
                    )))
                })?,
            };
            let app = hub.store.sync_from_disk(id, &who.path(), &resolutions)?;
            crate::pages::refresh_app_ide_files(&hub, &app.id);
            hub.front_door.names_changed.notify_one();
            hub.store.log_auth(
                &who.path(),
                "app.sync_from_disk",
                &format!("{}@{}", app.path, app.version.clone().unwrap_or_default()),
            )?;
            ok_json(app)
        }
        Some((id, "rollback")) => {
            let app = hub.store.rollback_app(id, field(&body, "version")?)?;
            crate::pages::refresh_app_ide_files(&hub, &app.id);
            hub.store.log_auth(&who.path(), "app.rollback", &app.path)?;
            ok_json(app)
        }
        Some((id, "uninstall")) => {
            let delete_data = match body.get("data").and_then(Value::as_str).unwrap_or("keep") {
                "keep" => false,
                "delete" => true,
                _ => {
                    return Err(ApiError(Error::invalid(
                        "data must be \"keep\" or \"delete\"",
                    )))
                }
            };
            let stripped = hub.store.uninstall_app(id, delete_data, &who.path())?;
            hub.front_door.names_changed.notify_one();
            hub.store
                .log_auth(&who.path(), "app.uninstall", &format!("apps/{id}"))?;
            ok_json(json!({"records_cleaned": stripped}))
        }
        Some((id, "issueToken")) => {
            let token = hub.store.issue_app_token(id)?;
            hub.store
                .log_auth(&who.path(), "app.token_issue", &format!("apps/{id}"))?;
            ok_json(token)
        }
        Some((id, "undoChanges")) => {
            let since = match body.get("since") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.trim().is_empty() => None,
                Some(Value::String(s)) => Some(s.as_str()),
                Some(_) => {
                    return Err(ApiError(Error::invalid(
                        "since must be an RFC 3339 timestamp string",
                    )));
                }
            };
            let dry_run = match body.get("dry_run") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return Err(ApiError(Error::invalid("dry_run must be a boolean")));
                }
            };
            let report = hub
                .store
                .undo_app_changes(id, since, dry_run, &who.path())?;
            if !dry_run {
                hub.store
                    .log_auth(&who.path(), "app.undo_changes", &format!("apps/{id}"))?;
            }
            ok_json(json!({
                "restored": report.restored,
                "deleted": report.deleted,
                "records": report.records,
                "dry_run": dry_run,
            }))
        }
        _ => Err(ApiError(Error::NotFound(format!(
            "no method at apps/{id_method}"
        )))),
    }
}

#[derive(Deserialize)]
struct SyncSchemaRequest {
    schema_version: u32,
    #[serde(default)]
    collections: Vec<homestead_core::Collection>,
    #[serde(default)]
    access: Option<homestead_core::access::AccessPolicy>,
}

fn truncate_utf8(s: &str, max_bytes: usize, suffix: &str) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let budget = max_bytes.saturating_sub(suffix.len());
    let mut end = 0;
    for (idx, ch) in s.char_indices() {
        if idx + ch.len_utf8() > budget {
            break;
        }
        end = idx + ch.len_utf8();
    }
    let mut out = s[..end].to_string();
    out.push_str(suffix);
    out
}

fn authorize_sync_schema(
    hub: &Hub,
    who: &Principal,
    id: &str,
) -> std::result::Result<(), ApiError> {
    if who.is_admin() {
        return Ok(());
    }
    let Principal::App {
        id: app,
        scopes,
        person,
        ..
    } = who
    else {
        return Err(ApiError(Error::PermissionDenied(format!(
            "{} can't sync schema for apps/{id}",
            who.path()
        ))));
    };
    if app != id {
        return Err(ApiError(Error::PermissionDenied(format!(
            "{} can't sync schema for apps/{id}",
            who.path()
        ))));
    }
    if matches!(person, Some((_, homestead_core::Role::Guest))) {
        return Err(ApiError(Error::PermissionDenied(
            "guests can't sync app schemas".into(),
        )));
    }
    if hub.store.is_agent_connection(app)? {
        return Err(ApiError(Error::PermissionDenied(
            "builder agents can't sync app schemas".into(),
        )));
    }
    if let Some(approval) = hub.store.app_approval(app)? {
        if approval.state != "approved"
            || approval.approved_scopes.is_empty()
            || scopes.is_empty()
        {
            return Err(ApiError(Error::PermissionDenied(format!(
                "apps/{app} must be approved by an admin before syncing schemas"
            ))));
        }
    } else if hub.store.manifest(app)?.is_none()
        && scopes
            .iter()
            .all(|s| homestead_core::oauth::BUILD_SCOPES.contains(&s.as_str()))
    {
        return Err(ApiError(Error::PermissionDenied(format!(
            "apps/{app} does not have approved app scopes to sync schemas"
        ))));
    }
    Ok(())
}

fn sync_schema(hub: &Hub, who: &Principal, id: &str, body: &Value) -> ApiResult {
    let req: SyncSchemaRequest = serde_json::from_value(body.clone())
        .map_err(|e| ApiError(Error::invalid(format!("syncSchema body isn't valid: {e}"))))?;
    if req.schema_version < 1 {
        return Err(ApiError(Error::invalid(
            "schema_version must be at least 1",
        )));
    }
    let app = hub.store.app(id)?;
    let existing_household = hub.store.collections()?;
    let existing_names: std::collections::HashSet<&str> =
        existing_household.iter().map(|c| c.name.as_str()).collect();

    let mut normalized = Vec::with_capacity(req.collections.len());
    let mut declared_names = std::collections::HashSet::with_capacity(req.collections.len());
    for coll in &req.collections {
        let spec = homestead_core::schema::normalize_collection_spec(coll)?;
        if !declared_names.insert(spec.name.clone()) {
            return Err(ApiError(Error::invalid(format!(
                "collection \"{}\" is declared more than once",
                spec.name
            ))));
        }
        normalized.push(spec);
    }
    for coll in &normalized {
        for target in homestead_core::schema::reference_targets(coll) {
            let ok = target == "people"
                || target == "blobs"
                || declared_names.contains(target)
                || existing_names.contains(target);
            if !ok {
                return Err(ApiError(Error::invalid(format!(
                    "collection \"{}\" references unknown collection \"{target}\"",
                    coll.name
                ))));
            }
        }
    }

    if let Some(ref pol) = req.access {
        pol.validate(&normalized)?;
    }

    let old_schema = hub.store.app_schema(id, None)?;
    let old_policy = hub.store.app_access_policy(id, None)?;
    let current_version = old_schema.as_ref().map(|s| s.schema_version).unwrap_or(0);
    let old_collections = old_schema
        .as_ref()
        .map(|s| s.collections.as_slice())
        .unwrap_or(&[]);

    if current_version > 0 && req.schema_version < current_version {
        return Err(ApiError(Error::invalid(format!(
            "cannot downgrade schema_version from {current_version} to {}",
            req.schema_version
        ))));
    }

    let mut diff = homestead_core::bindings::classify_schema_diff(
        old_collections,
        &normalized,
        &existing_household,
    );
    if req.access.is_some() {
        let (pol_tier, pol_changes) = homestead_core::access::AccessPolicy::classify_diff(
            old_policy.as_ref(),
            req.access.as_ref(),
        );
        diff.changes.extend(pol_changes);
        diff.tier = match (diff.tier, pol_tier) {
            (homestead_core::EvolutionTier::Breaking, _)
            | (_, homestead_core::EvolutionTier::Breaking) => {
                homestead_core::EvolutionTier::Breaking
            }
            (homestead_core::EvolutionTier::Additive, _)
            | (_, homestead_core::EvolutionTier::Additive) => {
                homestead_core::EvolutionTier::Additive
            }
            _ => homestead_core::EvolutionTier::Unchanged,
        };
    }

    match diff.tier {
        homestead_core::EvolutionTier::Unchanged => {
            let reported = if current_version > 0 {
                current_version
            } else {
                req.schema_version
            };
            ok_json(json!({
                "status": "unchanged",
                "schema_version": reported,
            }))
        }
        homestead_core::EvolutionTier::Additive => {
            if current_version > 0 && req.schema_version <= current_version {
                return Err(ApiError(Error::invalid(format!(
                    "schema changed; increment schema_version above {current_version}"
                ))));
            }
            let app_ns = crate::ops::app_namespace_for(&app.id, &app.extensions);
            hub.store.apply_additive_schema_evolution(
                id,
                old_schema.as_ref(),
                req.schema_version,
                &normalized,
                &app_ns,
                &who.path(),
            )?;
            if let Some(ref pol) = req.access {
                hub.store
                    .save_app_access_policy(id, req.schema_version, pol)?;
            }
            let summary: String = diff
                .changes
                .iter()
                .map(|c| c.summary.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            let detail = truncate_utf8(
                &format!(
                    "apps/{id} v{current_version}->v{}: {summary}",
                    req.schema_version
                ),
                300,
                "...",
            );
            hub.store
                .log_auth(&who.path(), "schema.auto_evolve", &detail)?;
            ok_json(json!({
                "status": "applied",
                "schema_version": req.schema_version,
                "changes": diff.changes,
            }))
        }
        homestead_core::EvolutionTier::Breaking => {
            if current_version > 0 && req.schema_version <= current_version {
                return Err(ApiError(Error::invalid(format!(
                    "schema changed; increment schema_version above {current_version}"
                ))));
            }
            let proposal = match hub
                .store
                .open_schema_migration_proposal(id, req.schema_version)?
            {
                Some(existing) => existing,
                None => {
                    let payload = homestead_core::proposal::SchemaMigrationPayload {
                        app_id: id.to_string(),
                        from_version: current_version,
                        schema_version: req.schema_version,
                        collections: normalized,
                        changes: diff.changes.clone(),
                        bindings: Vec::new(),
                        collection_resolutions: std::collections::HashMap::new(),
                        access: req.access.clone(),
                    };
                    let preview = hub.store.preview_schema_migration(&payload)?;
                    let payload_val = serde_json::to_value(&payload)
                        .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
                    let title = truncate_utf8(
                        &format!(
                            "Update {} schema to v{}",
                            app.display_name, req.schema_version
                        ),
                        200,
                        "",
                    );
                    let bullet_lines: Vec<String> = diff
                        .changes
                        .iter()
                        .map(|c| format!("- {}", c.summary))
                        .collect();
                    let summary = truncate_utf8(
                        &format!(
                            "{} wants to update its schema from v{current_version} to v{}:\n{}",
                            app.display_name,
                            req.schema_version,
                            bullet_lines.join("\n")
                        ),
                        3900,
                        "...",
                    );
                    let created = hub.store.create_proposal(
                        "schema_migration",
                        &title,
                        &summary,
                        &who.path(),
                        &payload_val,
                        &preview,
                    )?;
                    let task_title = truncate_utf8(
                        &format!(
                            "Help migrate {} schema to v{}",
                            app.display_name, req.schema_version
                        ),
                        200,
                        "",
                    );
                    let task_context = json!({
                        "app_id": id,
                        "app_display_name": app.display_name,
                        "from_version": current_version,
                        "schema_version": req.schema_version,
                        "proposal": created.path,
                        "changes": diff.changes,
                    });
                    hub.store.create_agent_task(
                        "schema_migration",
                        &task_title,
                        &summary,
                        task_context,
                        &who.path(),
                    )?;
                    created
                }
            };
            ok_json(json!({
                "status": "pending_approval",
                "proposal": proposal.path,
                "changes": diff.changes,
            }))
        }
    }
}

fn authorize_invite_guest(
    hub: &Hub,
    who: &Principal,
    id: &str,
) -> std::result::Result<(), ApiError> {
    if who.is_admin() {
        hub.store.app(id)?;
        return Ok(());
    }
    let Principal::App {
        id: app,
        scopes,
        person: Some((_, Role::Admin)),
        ..
    } = who
    else {
        return Err(ApiError(Error::PermissionDenied(
            "only admins or apps with invites:create_guest acting for an admin can invite guests"
                .into(),
        )));
    };
    if app != id {
        return Err(ApiError(Error::PermissionDenied(format!(
            "apps/{app} cannot invite guests for apps/{id}"
        ))));
    }
    if !scopes.iter().any(|s| s == "invites:create_guest") {
        return Err(ApiError(Error::PermissionDenied(format!(
            "apps/{id} does not have the invites:create_guest permission"
        ))));
    }
    hub.store.app(id)?;
    Ok(())
}

fn invite_response_json(
    hub: &Hub,
    invite: &homestead_core::auth::Invite,
    secret: &str,
) -> Result<Value, ApiError> {
    let mut out =
        serde_json::to_value(invite).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    let origin = hub.origin();
    let link = format!("{origin}/i/{}#{}", invite.id, secret);
    if let Ok(code) = qrcode::QrCode::new(link.as_bytes()) {
        let svg = code
            .render::<qrcode::render::svg::Color>()
            .min_dimensions(200, 200)
            .quiet_zone(true)
            .build();
        out["qr_svg"] = svg.into();
    }
    out["phones_can_reach"] = origin.starts_with("https://").into();
    out["invite_link"] = link.into();
    if let Some(app_id) = invite.app.as_deref().and_then(|a| a.strip_prefix("apps/")) {
        let app_link = format!("{origin}/apps/{app_id}/i/{}#{}", invite.id, secret);
        out["app_invite_link"] = app_link.into();
    }
    if let Some(lan_origin) = hub.lan_origin() {
        let lan_link = format!("{lan_origin}/i/{}#{}", invite.id, secret);
        out["lan_origin"] = lan_origin.into();
        out["lan_invite_link"] = lan_link.clone().into();
        if let Ok(code) = qrcode::QrCode::new(lan_link.as_bytes()) {
            let svg = code
                .render::<qrcode::render::svg::Color>()
                .min_dimensions(200, 200)
                .quiet_zone(true)
                .build();
            out["lan_qr_svg"] = svg.into();
        }
    }
    if let Some(lan_ip_origin) = hub.lan_ip_origin() {
        let lan_ip_link = format!("{lan_ip_origin}/i/{}#{}", invite.id, secret);
        out["lan_ip_origin"] = lan_ip_origin.into();
        out["lan_ip_invite_link"] = lan_ip_link.clone().into();
        if let Ok(code) = qrcode::QrCode::new(lan_ip_link.as_bytes()) {
            let svg = code
                .render::<qrcode::render::svg::Color>()
                .min_dimensions(200, 200)
                .quiet_zone(true)
                .build();
            out["lan_ip_qr_svg"] = svg.into();
        }
    }
    out["secret"] = secret.into();
    Ok(out)
}

/// `GET /v1/apps/{id}/native-links`
pub async fn get_app_native_links(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    match &who {
        Principal::Person { .. } => {}
        Principal::App { id: caller, .. } if caller == &id => {}
        _ => {
            return Err(ApiError(Error::PermissionDenied(format!(
                "you can't view native links for apps/{id}"
            ))));
        }
    }
    let _app = hub.store.app(&id)?;
    let cfg = hub.store.app_native_links(&id)?;
    ok_json(json!({
        "app": format!("apps/{id}"),
        "native_links": cfg,
    }))
}

/// `PATCH /v1/apps/{id}/native-links`
pub async fn patch_app_native_links(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let raw = crate::parse_json(&body)?;
    let cfg: Option<homestead_core::app::NativeLinksConfig> = if raw.is_null() {
        None
    } else if let Some(inner) = raw.get("native_links") {
        if inner.is_null() {
            None
        } else {
            Some(serde_json::from_value(inner.clone()).map_err(|e| {
                ApiError(Error::invalid(format!("invalid native_links: {e}")))
            })?)
        }
    } else {
        Some(
            serde_json::from_value(raw)
                .map_err(|e| ApiError(Error::invalid(format!("invalid native_links: {e}"))))?,
        )
    };
    let saved = hub.store.set_app_native_links(&id, cfg.as_ref())?;
    hub.store
        .log_auth(&who.path(), "app.update_native_links", &format!("apps/{id}"))?;
    ok_json(json!({
        "app": format!("apps/{id}"),
        "native_links": saved,
    }))
}

fn invite_guest(hub: &Hub, who: &Principal, id: &str, body: &Value) -> ApiResult {
    if let Some(role) = body.get("role").and_then(Value::as_str) {
        if role != "guest" {
            return Err(ApiError(Error::invalid(
                "inviteGuest can only create or invite people with role \"guest\"",
            )));
        }
    }
    let app = hub.store.app(id)?;
    let bindings = hub.store.active_bindings_for_app(id, None)?;
    let bound_targets: std::collections::HashSet<String> = bindings
        .iter()
        .map(|b| b.target_collection.clone())
        .collect();

    // 1. Resolve existing person OR create a new `role: "guest"` person.
    let person_rec = if let Some(existing) = body
        .get("person")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let pid = existing
            .strip_prefix("people/")
            .ok_or_else(|| ApiError(Error::invalid("person must look like people/<id>")))?;
        let rec = hub.store.get("people", pid)?;
        if rec.delete_time.is_some() {
            return Err(ApiError(Error::NotFound(format!("{existing} not found"))));
        }
        rec
    } else {
        let display_name = field(body, "display_name")?;
        let req_id = body
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        hub.store.create_as(
            "people",
            req_id,
            json!({ "display_name": display_name, "role": "guest" }),
            &who.path(),
            who.acting_person().as_deref(),
        )?
    };
    let person_path = person_rec.path();

    // 2. Optional group memberships.
    let groups: Vec<String> = match body.get("groups") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => serde_json::from_value(v.clone()).map_err(|_| {
            ApiError(Error::invalid(
                "groups must be a list of groups/<id> strings",
            ))
        })?,
    };
    for g in &groups {
        let gid = g
            .strip_prefix("groups/")
            .ok_or_else(|| ApiError(Error::invalid("group path must look like groups/<id>")))?;
        hub.store.add_group_member(
            gid,
            &person_path,
            &who.path(),
            who.acting_person().as_deref(),
        )?;
    }

    // 3. Upsert app-level access grant & per-person capability defaults.
    let app_capabilities: std::collections::BTreeMap<String, bool> =
        match body.get("app_capabilities") {
            None | Some(Value::Null) => std::collections::BTreeMap::new(),
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
                ApiError(Error::invalid(format!(
                    "app_capabilities must be a map of booleans: {e}"
                )))
            })?,
        };
    let granted_by = who.acting_person().unwrap_or_else(|| who.path());
    let mut created_grants = Vec::new();
    let app_grant = hub.store.upsert_grant(
        homestead_core::access::NewGrant {
            grantee: person_path.clone(),
            target: format!("apps/{id}"),
            app: Some(format!("apps/{id}")),
            role: homestead_core::access::ROLE_APP_ACCESS.to_string(),
            capabilities: app_capabilities,
            expire_time: None,
        },
        &granted_by,
        &who.path(),
    )?;
    created_grants.push(app_grant);

    // 4. Optional initial container/collection grants (bounded strictly to this app's collections).
    let grant_items: Vec<Value> = match body.get("grants") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.clone(),
        Some(_) => {
            return Err(ApiError(Error::invalid(
                "grants must be a list of grant objects",
            )))
        }
    };
    for item in grant_items {
        let raw_target = field(&item, "target")?;
        let role = field(&item, "role")?;
        let caps: std::collections::BTreeMap<String, bool> = match item.get("capabilities") {
            None | Some(Value::Null) => std::collections::BTreeMap::new(),
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
                ApiError(Error::invalid(format!("invalid grant capabilities: {e}")))
            })?,
        };
        let expire_time = item
            .get("expire_time")
            .and_then(Value::as_str)
            .map(str::to_string);

        // Canonicalize app-local collection name through active bindings & verify ownership.
        let (canonical_target, canonical_coll, app_coll) = match raw_target.split_once('/') {
            Some(("collections", c)) => {
                if let Some(b) = bindings.iter().find(|b| b.app_collection == c) {
                    (
                        format!("collections/{}", b.target_collection),
                        b.target_collection.clone(),
                        b.app_collection.clone(),
                    )
                } else {
                    (raw_target.to_string(), c.to_string(), c.to_string())
                }
            }
            Some((prefix, rec_id)) if prefix != "apps" => {
                if let Some(b) = bindings.iter().find(|b| b.app_collection == prefix) {
                    (
                        format!("{}/{rec_id}", b.target_collection),
                        b.target_collection.clone(),
                        b.app_collection.clone(),
                    )
                } else {
                    (raw_target.to_string(), prefix.to_string(), prefix.to_string())
                }
            }
            _ => {
                return Err(ApiError(Error::invalid(format!(
                    "grant target \"{raw_target}\" must be a collection or record path"
                ))));
            }
        };
        let owned_by_app = bound_targets.contains(&canonical_coll)
            || app
                .scopes
                .iter()
                .any(|s| s.split_once(':').is_some_and(|(c, _)| c == app_coll));
        if !owned_by_app {
            return Err(ApiError(Error::PermissionDenied(format!(
                "apps/{id} cannot grant access outside its own collections ({raw_target})"
            ))));
        }

        let g = hub.store.upsert_grant(
            homestead_core::access::NewGrant {
                grantee: person_path.clone(),
                target: canonical_target,
                app: Some(format!("apps/{id}")),
                role: role.to_string(),
                capabilities: caps,
                expire_time,
            },
            &granted_by,
            &who.path(),
        )?;
        created_grants.push(g);
    }

    // 5. Mint app-scoped invite link.
    let max_devices = body.get("max_devices").and_then(Value::as_i64);
    let claim_ttl_seconds = body.get("claim_ttl_seconds").and_then(Value::as_i64);
    let (invite, secret) = hub.store.create_app_invite(
        &person_path,
        id,
        max_devices,
        claim_ttl_seconds,
        &[],
        &[],
    )?;
    hub.store.log_auth(
        &who.path(),
        "invite.create_guest",
        &format!("{person_path} for apps/{id}"),
    )?;
    let invite_val = invite_response_json(hub, &invite, &secret)?;
    let invite_link = invite_val["invite_link"].clone();
    let app_invite_link = invite_val["app_invite_link"].clone();
    ok_json(json!({
        "person": person_rec.to_json(),
        "invite": invite_val,
        "grants": created_grants,
        "invite_link": invite_link,
        "app_invite_link": app_invite_link,
        "secret": secret,
    }))
}

// Invites

pub async fn list_invites(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    ok_json(json!({"results": hub.store.invites()?}))
}

/// Makes an invite and returns its link. The link holds the secret after
/// `#`, which browsers never send to a server, and it's shown only once.
pub async fn create_invite(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let person = field(&body, "person")?;
    let max_devices = body.get("max_devices").and_then(Value::as_i64);
    let (invite, secret) = if let Some(app_path) = body
        .get("app")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let claim_ttl = body.get("claim_ttl_seconds").and_then(Value::as_i64);
        let initial_groups: Vec<String> = match body.get("groups") {
            None | Some(Value::Null) => Vec::new(),
            Some(v) => serde_json::from_value(v.clone())
                .map_err(|_| ApiError(Error::invalid("groups must be a list of strings")))?,
        };
        let initial_grants: Vec<homestead_core::access::NewGrant> = match body.get("grants") {
            None | Some(Value::Null) => Vec::new(),
            Some(v) => serde_json::from_value(v.clone())
                .map_err(|e| ApiError(Error::invalid(format!("invalid grants: {e}"))))?,
        };
        hub.store.create_app_invite(
            person,
            app_path,
            max_devices,
            claim_ttl,
            &initial_groups,
            &initial_grants,
        )?
    } else {
        hub.store.create_invite(person, max_devices)?
    };
    if let Some(share) = body.get("share").and_then(Value::as_str) {
        let sid = share
            .strip_prefix("shares/")
            .ok_or_else(|| ApiError(Error::invalid("share must look like shares/<id>")))?;
        let s = hub.store.share(sid)?;
        if !s.people.contains(&invite.person) {
            return Err(ApiError(Error::invalid(format!(
                "{share} isn't shared with {}",
                invite.person
            ))));
        }
        hub.store.set_invite_share(&invite.id, share)?;
    }
    hub.store
        .log_auth(&who.path(), "invite.create", &invite.person)?;
    ok_json(invite_response_json(&hub, &invite, &secret)?)
}

/// `GET /v1/examples`: lists the built-in starter apps embedded in the hub.
pub async fn list_examples(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    if !matches!(who, Principal::Person { .. }) {
        return Err(ApiError(Error::PermissionDenied(
            "sign in to your Homestead first".into(),
        )));
    }
    let installed: std::collections::HashSet<String> = hub
        .store
        .apps()?
        .into_iter()
        .filter(|a| a.version.is_some())
        .map(|a| a.id)
        .collect();
    let mut results = Vec::new();
    for &(app_id, file, content) in crate::examples::EXAMPLES {
        if file != "manifest.json" {
            continue;
        }
        let Ok(m) = serde_json::from_str::<Value>(content) else {
            continue;
        };
        results.push(json!({
            "id": app_id,
            "display_name": m["display_name"],
            "description": m["description"],
            "version": m["version"],
            "permissions": m["permissions"],
            "installed": installed.contains(app_id),
        }));
    }
    ok_json(json!({"results": results}))
}

/// `POST /v1/apps:installExample` `{"id": "grocery-list"}`: one-click install
/// of a built-in starter app (admins only).
pub async fn install_example(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let id = field(&body, "id")?;
    let mut files = std::collections::BTreeMap::new();
    for &(app_id, file, content) in crate::examples::EXAMPLES {
        if app_id == id {
            files.insert(file.to_string(), content.as_bytes().to_vec());
        }
    }
    if files.is_empty() {
        return Err(ApiError(Error::NotFound(format!(
            "no starter app named {id}"
        ))));
    }
    let app = hub.store.install_app(&files, &who.path())?;
    crate::pages::refresh_app_ide_files(&hub, &app.id);
    hub.front_door.names_changed.notify_one();
    hub.store.log_auth(
        &who.path(),
        "app.install",
        &format!("{}@{}", app.path, app.version.clone().unwrap_or_default()),
    )?;
    ok_json(app)
}

/// `GET /v1/homestead/app-storage-settings`: active Apps folder and provisioned Agent Skills.
pub async fn get_app_storage_settings(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    app_storage_settings_json(&hub)
}

fn app_storage_settings_json(hub: &Hub) -> ApiResult {
    let active = hub.store.apps_dir();
    let default = hub.store.default_apps_dir();
    let saved = hub
        .store
        .setting(homestead_core::app_disk::APPS_DIR_SETTING)?
        .filter(|s| !s.trim().is_empty());
    let skills: Vec<&str> = homestead_core::skills::SKILLS.iter().map(|s| s.id).collect();
    ok_json(json!({
        "path": "homestead/app-storage-settings",
        "folder": active.to_string_lossy(),
        "default_folder": default.to_string_lossy(),
        "is_custom": saved.is_some(),
        "skills": skills,
    }))
}

/// `PATCH /v1/homestead/app-storage-settings`: changes the live Apps folder (local admin only).
pub async fn set_app_storage_settings(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    if let Some(v) = body.get("folder") {
        let raw = if v.is_null() {
            ""
        } else {
            v.as_str()
                .ok_or_else(|| ApiError(Error::invalid("folder must be a string")))?
        };
        hub.store.set_apps_dir(Some(raw))?;
        crate::pages::refresh_all_app_ide_files(&hub);
        hub.store.log_auth(
            &who.path(),
            "app_storage_settings.update",
            "homestead/app-storage-settings",
        )?;
    }
    app_storage_settings_json(&hub)
}

pub async fn revoke_invite(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    hub.store.revoke_invite(&id)?;
    hub.store
        .log_auth(&who.path(), "invite.revoke", &format!("invites/{id}"))?;
    ok_json(json!({}))
}

/// `invites/{id}:claim`, called by the guest's device with no sign-in.
pub async fn invite_method(
    State(hub): State<AppState>,
    Path(id_method): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let body = crate::parse_json(&body)?;
    match id_method.split_once(':') {
        Some((id, "claim")) => {
            let ip = client_ip(&headers);
            hub.limiter
                .check(&format!("claim:{ip}:{id}"), 10, TEN_MINUTES)?;
            hub.limiter
                .check(&format!("claim-global:{id}"), 100, TEN_MINUTES)?;
            let token = hub.store.claim_invite(
                id,
                field(&body, "secret")?,
                body.get("device_name").and_then(Value::as_str),
            )?;
            hub.store
                .log_auth(&token.principal, "invite.claim", &format!("invites/{id}"))?;
            let mut out = serde_json::to_value(&token)
                .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
            if let Some(share) = hub.store.invite_share(id)? {
                out["share"] = share.into();
            }
            if wants_cookie(&body) {
                let t = token.token.clone();
                return with_cookie_for_headers(
                    &hub,
                    &headers,
                    &out,
                    Some(&t),
                    homestead_core::auth::DEVICE_SECONDS,
                );
            }
            ok_json(out)
        }
        Some((id, "claimForApp")) => {
            let ip = client_ip(&headers);
            hub.limiter
                .check(&format!("claim:{ip}:{id}"), 10, TEN_MINUTES)?;
            hub.limiter
                .check(&format!("claim-global:{id}"), 100, TEN_MINUTES)?;
            let device_name = body.get("device_name").and_then(Value::as_str);
            let claimed = hub.store.claim_invite_for_app(
                id,
                field(&body, "secret")?,
                device_name,
                body.get("client_id").and_then(Value::as_str),
            )?;
            hub.store.log_auth(
                &claimed.person,
                "invite.claim_app",
                &format!("invites/{id} -> {}", claimed.app),
            )?;
            let mut out = serde_json::to_value(&claimed)
                .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
            // Optional device mTLS certificate enrollment using the invite's
            // admin-authorized proof of onboarding: key stays on the device,
            // and the issued cert is bound to this connection_id so revoking
            // the connection immediately revokes the cert.
            if let Some(csr) = body
                .get("csr_pem")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let app_id = claimed.app.strip_prefix("apps/");
                let label = device_name
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(app_id)
                    .unwrap_or("App device");
                let (record, cert_pem, ca_cert_pem) = crate::frontdoor_mtls::issue_from_csr(
                    &hub,
                    csr,
                    &claimed.person,
                    app_id,
                    Some(&claimed.connection_id),
                    label,
                    "app",
                )?;
                hub.store.log_auth(
                    &claimed.person,
                    "front_door.mtls.issue",
                    &format!("client-certs/{}", record.id),
                )?;
                out["client_cert"] = record.to_json();
                out["cert_pem"] = cert_pem.into();
                out["ca_cert_pem"] = ca_cert_pem.into();
            }
            ok_json(out)
        }
        _ => Err(ApiError(Error::NotFound(format!(
            "no method at invites/{id_method}"
        )))),
    }
}

// Devices and passkeys

pub async fn list_devices(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(person): Path<String>,
) -> ApiResult {
    self_or_admin(&who, &person)?;
    ok_json(json!({"results": hub.store.devices(&format!("people/{person}"))?}))
}

pub async fn remove_device(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((person, id)): Path<(String, String)>,
) -> ApiResult {
    self_or_admin(&who, &person)?;
    hub.store.remove_device(&format!("people/{person}"), &id)?;
    hub.store.log_auth(
        &who.path(),
        "device.remove",
        &format!("people/{person}/devices/{id}"),
    )?;
    ok_json(json!({}))
}

pub async fn list_passkeys(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(person): Path<String>,
) -> ApiResult {
    self_or_admin(&who, &person)?;
    ok_json(json!({"results": hub.store.passkeys(&format!("people/{person}"))?}))
}

pub async fn delete_passkey(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((person, id)): Path<(String, String)>,
) -> ApiResult {
    self_or_admin(&who, &person)?;
    hub.store.delete_passkey(&format!("people/{person}"), &id)?;
    hub.store.log_auth(
        &who.path(),
        "passkey.remove",
        &format!("people/{person}/passkeys/{id}"),
    )?;
    ok_json(json!({}))
}

#[derive(Deserialize)]
pub struct EventsQuery {
    target: Option<String>,
    max_page_size: Option<i64>,
}

/// The log of sign-in and access changes, newest first.
pub async fn list_auth_events(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<EventsQuery>,
) -> ApiResult {
    who.require_admin()?;
    let events = hub
        .store
        .auth_events(q.target.as_deref(), q.max_page_size.unwrap_or(100))?;
    ok_json(json!({"results": events}))
}

pub async fn list_app_runs(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    hub.store.app(&id)?;
    ok_json(json!({"results": hub.store.runs(&id, 100)?}))
}

/// Only paths on the same origin, like `/index.html?x=1`.
pub(crate) fn safe_return_path(path: Option<&str>) -> Result<String, ApiError> {
    let path = path.unwrap_or("/");
    let ok = path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains('\\')
        && !path.contains('#')
        && path.chars().all(|c| c.is_ascii_graphic());
    if ok {
        Ok(path.to_string())
    } else {
        Err(ApiError(Error::invalid(
            "return_to must be a path like /index.html",
        )))
    }
}

pub(crate) fn redirect(location: &str) -> ApiResult {
    use axum::response::IntoResponse;
    let mut res = axum::http::StatusCode::FOUND.into_response();
    res.headers_mut().insert(
        header::LOCATION,
        axum::http::HeaderValue::from_str(location)
            .map_err(|_| ApiError(Error::invalid("bad redirect")))?,
    );
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    res.headers_mut().insert(
        header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    Ok(res)
}

pub(crate) fn percent_encode(s: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// True when a request looks like a browser page navigation rather than an API call.
pub(crate) fn prefers_html_redirect(headers: &HeaderMap) -> bool {
    if headers.contains_key(header::AUTHORIZATION) {
        return false;
    }
    !matches!(
        headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()),
        Some(accept) if accept.contains("application/json") && !accept.contains("text/html")
    )
}

/// Redirects an unauthenticated browser navigation to the Homestead sign-in screen,
/// returning to `next_path` once the person signs in.
pub(crate) fn sign_in_redirect(hub: &Hub, next_path: &str) -> ApiResult {
    let prefix = hub
        .sandbox
        .as_deref()
        .map(|s| format!("/sandboxes/{s}"))
        .unwrap_or_default();
    let full_next = format!("{prefix}{next_path}");
    redirect(&format!(
        "{prefix}/#/signin?next={}",
        percent_encode(&full_next)
    ))
}

/// Builds the app-origin redirect URL for `:authorizePage` and `shares/{id}:open`.
/// Over the public front door, routes through `/_homestead/enter?ticket=...&next=...`
/// so the app origin mints an `HttpOnly; Secure` `__Host-hs_app` gate cookie while
/// preserving `#homestead_token=...` across the 302 redirect.
pub(crate) fn app_entry_url(
    hub: &Hub,
    headers: &HeaderMap,
    app_id: &str,
    path_with_query: &str,
    token: &str,
    ttl_secs: u64,
) -> String {
    let origin = hub.app_origin_for_headers(app_id, headers);
    let normalized = if path_with_query.starts_with('/') {
        path_with_query.to_string()
    } else {
        format!("/{path_with_query}")
    };
    if headers.get("x-homestead-via-front-door").is_some() {
        let ticket = hub.front_door_policy.issue_app_ticket(app_id, ttl_secs);
        format!(
            "{origin}/_homestead/enter?ticket={ticket}&next={}#homestead_token={token}",
            percent_encode(&normalized)
        )
    } else {
        format!("{origin}{normalized}#homestead_token={token}")
    }
}

/// `GET /v1/apps/{id}:authorizePage?return_to=/path`: an app page sends a
/// signed-in household member here; the hub sends them back to the app's
/// origin with a page token after `#`, acting as the app for that person.
fn authorize_page(
    hub: &Hub,
    who: &Principal,
    app_id: &str,
    return_to: Option<&str>,
    headers: &HeaderMap,
) -> ApiResult {
    let Principal::Person { id, role } = who else {
        return Err(ApiError(Error::PermissionDenied(
            "sign in to your Homestead first".into(),
        )));
    };
    if *role == Role::Guest {
        return Err(ApiError(Error::PermissionDenied(
            "guests can only open shared pages".into(),
        )));
    }
    let path = safe_return_path(return_to)?;
    if hub.store.manifest(app_id)?.and_then(|m| m.pages).is_none() {
        return Err(ApiError(Error::NotFound(format!(
            "apps/{app_id} has no pages"
        ))));
    }
    let token = hub
        .store
        .issue_page_token(app_id, &format!("people/{id}"))?;
    redirect(&app_entry_url(
        hub,
        headers,
        app_id,
        &path,
        &token.token,
        homestead_core::Store::PAGE_SECONDS as u64,
    ))
}

/// The app itself (its token, an approved native OAuth app, or a page acting
/// for a non-guest person) or an admin.
fn require_app_or_admin(hub: &Hub, who: &Principal, app_id: &str) -> Result<(), ApiError> {
    if who.is_admin() {
        return Ok(());
    }
    match who {
        Principal::App { id, person, .. } if id == app_id => {
            if matches!(person, Some((_, homestead_core::Role::Guest))) {
                return Err(ApiError(Error::PermissionDenied(
                    "guests can't access app state".into(),
                )));
            }
            if let Some(approval) = hub.store.app_approval(id)? {
                if approval.state != "approved" {
                    return Err(ApiError(Error::PermissionDenied(format!(
                        "apps/{id} must be approved by an admin before accessing app state"
                    ))));
                }
            }
            Ok(())
        }
        _ => Ok(who.require_admin()?),
    }
}

/// `GET /v1/apps/{id}/state`: the app's own small JSON state.
pub async fn get_app_state(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_app_or_admin(&hub, &who, &id)?;
    ok_json(hub.store.app_state(&id)?)
}

/// `PATCH /v1/apps/{id}/state`: JSON Merge Patch on `values`.
pub async fn patch_app_state(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    require_app_or_admin(&hub, &who, &id)?;
    let body = crate::parse_json(&body)?;
    let patch = body.get("values").cloned().unwrap_or(Value::Null);
    ok_json(hub.store.patch_app_state(&id, &patch)?)
}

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
use homestead_core::auth::{hash_secret, App};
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
    /// Set once the hub is shared, for background work that outlives a request.
    me: std::sync::OnceLock<std::sync::Weak<Hub>>,
    /// Set by `serve::start` so front-door setup/removal can start and stop live.
    runtime_handle: std::sync::OnceLock<(axum::Router, std::path::PathBuf)>,
    pub store: Store,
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
    flat_hosts: std::sync::atomic::AtomicBool,
    sandbox_ai_mode: std::sync::RwLock<crate::ai::SandboxAiMode>,
    changes_tx: tokio::sync::watch::Sender<i64>,
    schema_tx: tokio::sync::watch::Sender<u64>,
    tools_tx: tokio::sync::watch::Sender<u64>,
    pub(crate) mcp_sessions: crate::mcp::McpSessions,
    pub hooks: std::sync::Arc<crate::hooks_runtime::HookRuntime>,
    pub extensions: std::sync::Arc<crate::library::ExtensionRegistry>,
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
        let initial_seq = store.latest_change().unwrap_or(0);
        let (changes_tx, _) = tokio::sync::watch::channel(initial_seq);
        {
            let tx = changes_tx.clone();
            store.set_change_observer(std::sync::Arc::new(move |seq| {
                tx.send_if_modified(|cur| {
                    if seq > *cur {
                        *cur = seq;
                        true
                    } else {
                        false
                    }
                });
            }));
        }
        let (schema_tx, _) = tokio::sync::watch::channel(0u64);
        let (tools_tx, _) = tokio::sync::watch::channel(0u64);
        {
            let tx = schema_tx.clone();
            store.set_schema_observer(std::sync::Arc::new(move || {
                tx.send_modify(|v| *v = v.wrapping_add(1));
            }));
        }
        let allow_local_hooks = homestead_core::oauth::is_loopback_origin(&local_origin);
        let hooks = std::sync::Arc::new(crate::hooks_runtime::HookRuntime::new(allow_local_hooks));
        {
            let rt = std::sync::Arc::clone(&hooks);
            store.set_outbox_observer(std::sync::Arc::new(move |invs| {
                rt.notify_outbox(invs);
            }));
        }
        let hub = Hub {
            store,
            local_origin: Mutex::new(local_origin),
            lan_info: Mutex::new(None),
            origin_state: std::sync::RwLock::new(origin_state),
            setup_code: Mutex::new(config.setup_code),
            limiter: Limiter::default(),
            sandbox: config.sandbox,
            local_key: config.local_key,
            me: std::sync::OnceLock::new(),
            runtime_handle: std::sync::OnceLock::new(),
            backup_lock: Mutex::new(()),
            ceremonies: Mutex::new(HashMap::new()),
            front_door: Default::default(),
            front_door_policy: Default::default(),
            flat_hosts: Default::default(),
            sandbox_ai_mode: std::sync::RwLock::new(default_sandbox_ai),
            changes_tx,
            schema_tx,
            tools_tx,
            mcp_sessions: crate::mcp::McpSessions::default(),
            hooks,
            extensions: std::sync::Arc::new(crate::library::ExtensionRegistry::default()),
        };
        Ok(hub)
    }

    /// Subscribes to real-time `changes.seq` notifications emitted on every committed write.
    pub fn subscribe_changes(&self) -> tokio::sync::watch::Receiver<i64> {
        self.changes_tx.subscribe()
    }

    /// Subscribes to real-time notifications emitted whenever a collection schema is created,
    /// updated, or deleted.
    pub fn subscribe_schema_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.schema_tx.subscribe()
    }

    /// Subscribes to real-time notifications emitted whenever MCP-exposed Custom Actions change.
    pub fn subscribe_tools_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.tools_tx.subscribe()
    }

    /// Broadcasts a tool catalog change (triggers MCP `notifications/tools/list_changed`).
    pub fn notify_tools_changed(&self) {
        self.tools_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    /// Returns an `Arc<Hub>` once [`Hub::set_shared`] has been called.
    pub(crate) fn shared_arc(&self) -> Option<std::sync::Arc<Hub>> {
        self.me.get().and_then(|w| w.upgrade())
    }

    /// True when the Homestead app platform capability is enabled on this instance.
    pub fn has_apps(&self) -> bool {
        self.extensions.has_capability("apps")
    }

    /// Advertised platform label (`"homestead"` when the app platform is attached, else `"homebase"`).
    pub fn edition_name(&self) -> &'static str {
        if self.has_apps() {
            "homestead"
        } else {
            "homebase"
        }
    }

    /// Lists collections visible on this instance (`users` + custom collections).
    pub fn collections(&self) -> homestead_core::Result<Vec<homestead_core::Collection>> {
        self.store.collections()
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

    pub(crate) fn has_setup_code(&self) -> bool {
        self.setup_code.lock().expect("setup lock").is_some()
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
/// Over HTTPS remote transports (the public front door or Tailscale Serve),
/// only `__Host-hs_session` is accepted so sibling subdomains cannot perform
/// `Domain=.example` cookie tossing. Locally/LAN HTTP falls back to `hs_session`.
pub fn cookie(headers: &HeaderMap) -> Option<&str> {
    if headers.get("x-homestead-via-front-door").is_some()
        || headers.get("x-homestead-via-tailscale").is_some()
    {
        return find_cookie(headers, HOST_COOKIE);
    }
    find_cookie(headers, HOST_COOKIE).or_else(|| find_cookie(headers, COOKIE))
}

/// Raw bearer or session cookie token carried by `headers`, if any.
pub fn raw_token(headers: &HeaderMap) -> Option<&str> {
    bearer(headers).or_else(|| cookie(headers))
}

/// The caller of a request that changes something. A bearer token works as
/// is. A cookie also needs the `X-Homestead-Request` header, which other
/// sites can't send, so a cookie alone can't be used for cross-site writes.
pub fn require(hub: &Hub, headers: &HeaderMap) -> Result<Principal, ApiError> {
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
pub fn require_read(hub: &Hub, headers: &HeaderMap) -> Result<Principal, ApiError> {
    if let Some(token) = bearer(headers).or_else(|| cookie(headers)) {
        return Ok(hub.store.authenticate(token)?);
    }
    Err(ApiError(Error::Unauthenticated("sign in first".into())))
}

impl Hub {
    /// True when this hub is an ephemeral in-memory App Studio sandbox.
    pub fn is_sandbox(&self) -> bool {
        self.sandbox.is_some()
    }

    /// Records the shared handle; called once by the router.
    pub fn set_shared(self: &std::sync::Arc<Self>) {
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

    pub fn set_lan_info(&self, ip: std::net::Ipv4Addr, port: u16) {
        *self.lan_info.lock().expect("lan info lock") = Some((ip, port));
    }

    pub fn lan_ip(&self) -> Option<String> {
        self.lan_info
            .lock()
            .expect("lan info lock")
            .map(|(ip, _)| ip.to_string())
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

    /// Returns the hub's local HTTP origin (e.g. `http://127.0.0.1:8787`).
    pub fn local_origin(&self) -> String {
        self.local_origin.lock().expect("local origin lock").clone()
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
            let target = ts
                .clone()
                .unwrap_or_else(|| self.local_origin.lock().expect("local origin lock").clone());
            self.set_origin(&target)?;
            if ts.is_some() {
                if let Some((router, _)) = self.runtime_handle.get() {
                    crate::tailscale::start(self.clone(), router.clone());
                }
            }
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

    /// `Set-Cookie` for a session token, or to clear it.
    pub fn session_cookie(&self, token: Option<&str>, max_age: i64) -> String {
        let is_https = self.origin().starts_with("https://");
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

/// A JSON response that also sets (or clears) the session cookie.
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

/// Resolves the [`homestead_core::ActorContext`] for `who`, attaching any hook recursion
/// metadata (`origin_hook`, `trigger_depth`) carried by a `hook_invocation` bearer token.
pub fn actor_from_headers(
    hub: &Hub,
    headers: &HeaderMap,
    who: &Principal,
) -> Result<homestead_core::ActorContext, ApiError> {
    let mut actor = hub.store.actor_context(who)?;
    if let Some(tok) = raw_token(headers) {
        if tok.starts_with("hbi_") {
            if let Ok((_, meta)) = hub.store.authenticate_with_hook_meta(tok) {
                actor = actor.with_hook_meta(meta.origin_hook, meta.trigger_depth);
            }
        }
    }
    Ok(actor)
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

/// The account itself (`users/{id}` or `superusers/{id}`), or an admin (superuser).
fn self_or_admin(who: &Principal, account_path: &str) -> Result<(), ApiError> {
    if who.is_admin() || who.path() == account_path {
        Ok(())
    } else {
        Err(ApiError(Error::PermissionDenied(
            "only that user or an admin can do this".into(),
        )))
    }
}

pub fn field<'a>(body: &'a Value, name: &str) -> Result<&'a str, ApiError> {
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

/// Who can reach this Homestead: `local` (home network only), `tailscale`,
/// or `relay` (the front door — E2E relay or Cloudflare Tunnel).
pub const REMOTE_ACCESS: &[&str] = &["local", "tailscale", "relay"];

fn homestead_json(hub: &Hub) -> Result<Value, ApiError> {
    let has_superuser = hub.store.has_superuser()?;
    let mut v = json!({
        "path": "homestead",
        "display_name": hub.store.setting("homestead_name")?,
        "emblem": hub.store.homestead_emblem()?,
        "accent_color": hub.store.homestead_accent_color()?,
        "setup_complete": !hub.store.needs_setup()? || has_superuser,
        "has_superuser": has_superuser,
        "remote_access": hub.store.setting("remote_access")?.unwrap_or_else(|| "local".into()),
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
    });
    if let Some(lan_origin) = hub.lan_origin() {
        v["lan_origin"] = lan_origin.into();
    }
    if let Some(lan_ip_origin) = hub.lan_ip_origin() {
        v["lan_ip_origin"] = lan_ip_origin.into();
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
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    if headers.get("x-homestead-via-front-door").is_some()
        && (body.get("front_door").is_some() || body.get("remote_access").is_some())
    {
        return Err(ApiError(Error::PermissionDenied(
            "front-door and remote-access settings can only be changed on your home network or this computer".into(),
        )));
    }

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

/// `GET /v1/homestead/stats`: counts for the overview (admins).
pub async fn stats(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let mut collections = serde_json::Map::new();
    for c in hub.store.collections()? {
        collections.insert(c.name.clone(), hub.store.count(&c.name)?.into());
    }
    ok_json(json!({
        "collections": collections,
        "apps": hub.store.apps()?.len(),
        "open_proposals": hub.store.count_pending_proposals(&who).unwrap_or(0),
        "files": hub.store.blobs(None, 1000)?.len(),
    }))
}

/// `POST /v1/sessions:localSignIn {key, person}`: the desktop app, on the
/// same computer, signs in an admin with the key the hub keeps beside its
/// database. Only accepted over loopback.
fn local_sign_in(hub: &Hub, peer_is_loopback: bool, body: &Value) -> ApiResult {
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
    // Without a requested account, sign in the first superuser.
    let account = match body
        .get("user")
        .or_else(|| body.get("person"))
        .and_then(Value::as_str)
    {
        Some(p) => {
            if p.starts_with("superusers/") {
                p.to_string()
            } else {
                format!("superusers/{}", p.strip_prefix("people/").unwrap_or(p))
            }
        }
        None => hub
            .store
            .list_superusers()?
            .into_iter()
            .next()
            .map(|su| su.path)
            .ok_or_else(|| {
                ApiError(Error::FailedPrecondition(
                    "set up your Homestead first".into(),
                ))
            })?,
    };
    let Some(su_id) = account.strip_prefix("superusers/") else {
        return Err(ApiError(Error::PermissionDenied(
            "local sign-in is for admins".into(),
        )));
    };
    hub.store.get_superuser(su_id).map_err(|_| {
        ApiError(Error::PermissionDenied(
            "local sign-in is for admins".into(),
        ))
    })?;
    let session = hub.store.start_session(&account, Some("This computer"))?;
    hub.store
        .log_auth(&account, "session.start_local", &account)?;
    let token = session.token.clone();
    with_cookie(
        hub,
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
    let actor = hub.store.actor_context(&who)?;
    let body = match &who {
        Principal::Superuser { id, email } => {
            let mut v = json!({
                "principal": who.path(),
                "kind": "superuser",
                "is_superuser": true,
                "role": "admin",
                "email": email,
                "groups": actor.groups,
                "via_front_door": headers.get("x-homestead-via-front-door").is_some(),
            });
            if let Ok(su) = hub.store.get_superuser(id) {
                v["display_name"] = su.display_name.into();
            }
            if let Some(until) =
                raw_token(&headers).and_then(|t| hub.front_door_policy.step_up_until(t))
            {
                v["step_up_until"] = until.into();
            }
            v
        }
        Principal::User { id, email } => {
            let mut v = json!({
                "principal": who.path(),
                "kind": "user",
                "is_superuser": false,
                "role": "user",
                "email": email,
                "groups": actor.groups,
                "via_front_door": headers.get("x-homestead-via-front-door").is_some(),
            });
            if let Ok(rec) = hub.store.get("users", id) {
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
            user,
            ..
        } => {
            let mut v = json!({
                "principal": who.path(),
                "scopes": scopes,
                "extensions": extensions,
                "acting_for": user.as_ref().map(|u| u.path.clone()),
            });
            if let Some(u) = user {
                v["acting_for_role"] = json!(if u.is_superuser { "admin" } else { "user" });
                if let Ok(Some(name)) = hub.store.account_display_name(&u.path) {
                    v["acting_for_display_name"] = name.into();
                }
            }
            v
        }
    };
    ok_json(body)
}

/// Collection-level custom methods: `sessions:*`.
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
        ("sessions", "startPasskeySignIn") => {
            let person = body
                .get("principal")
                .or_else(|| body.get("user"))
                .or_else(|| body.get("person"))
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
                return with_cookie(
                    hub,
                    &session,
                    Some(&token),
                    homestead_core::auth::SESSION_SECONDS,
                );
            }
            ok_json(session)
        }
        ("sessions", "startStepUp") => {
            let who = require(hub, headers)?;
            if !matches!(who, Principal::Superuser { .. } | Principal::User { .. }) {
                return Err(ApiError(Error::PermissionDenied(
                    "only signed-in humans can confirm with a passkey".into(),
                )));
            }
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
        ("sessions", "recover") => crate::backups::recover(hub, ip, via_front_door, &body),
        ("sessions", "localSignIn") => {
            let loopback = headers
                .get("x-homestead-peer")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|ip| ip == "loopback");
            local_sign_in(hub, loopback, &body)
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
            with_cookie(hub, &json!({}), None, 0)
        }
        (c, m) => Err(ApiError(Error::NotFound(format!(
            "no method named {c}:{m}"
        )))),
    }
}

/// `{users|superusers}/{id}:{method}` passkey and access-revocation methods.
pub(crate) fn account_method(
    hub: &Hub,
    who: &Principal,
    account_path: &str,
    method: &str,
    body: &Value,
) -> ApiResult {
    let (_, id) = homestead_core::auth::validate_account_path(account_path)?;
    match method {
        "startPasskeyRegistration" => {
            self_or_admin(who, account_path)?;
            if !hub.store.account_active(account_path)? {
                return Err(ApiError(Error::NotFound(format!("{account_path} not found"))));
            }
            let shown = hub
                .store
                .account_display_name(account_path)?
                .unwrap_or_else(|| id.to_string());
            let exclude: Vec<_> = stored_passkeys(hub, account_path)?
                .iter()
                .map(|(_, pk)| pk.cred_id().clone())
                .collect();
            let (options, state) = hub
                .webauthn()
                .start_passkey_registration(
                    user_uuid(hub, account_path)?,
                    account_path,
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
                person: account_path.to_string(),
                display_name,
                state,
            });
            ok_json(json!({"ceremony_id": ceremony_id, "options": options}))
        }
        "finishPasskeyRegistration" => {
            self_or_admin(who, account_path)?;
            let Ceremony::Register {
                person: started_for,
                display_name,
                state,
            } = hub.take_ceremony(field(body, "ceremony_id")?)?
            else {
                return Err(ApiError(Error::invalid(
                    "that request wasn't a passkey registration",
                )));
            };
            if started_for != account_path {
                return Err(ApiError(Error::invalid(
                    "that request was for someone else",
                )));
            }
            let cred: RegisterPublicKeyCredential = credential(body)?;
            let passkey = hub
                .webauthn()
                .finish_passkey_registration(&cred, &state)
                .map_err(passkey_failed)?;
            let data = serde_json::to_string(&passkey)
                .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
            let added = hub.store.add_passkey(account_path, &display_name, &data)?;
            hub.store
                .log_auth(&who.path(), "passkey.add", &added.path)?;
            ok_json(added)
        }
        "revokeAllAccess" => {
            who.require_admin()?;
            if !hub.store.account_active(account_path)? {
                return Err(ApiError(Error::NotFound(format!("{account_path} not found"))));
            }
            hub.store.revoke_all_access(account_path)?;
            hub.store
                .log_auth(&who.path(), "access.revoke_all", account_path)?;
            ok_json(json!({}))
        }
        other => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
    }
}

// API Clients & Scoped Tokens (`apps`)

fn app_json(app: &App) -> Result<Value, ApiError> {
    serde_json::to_value(app).map_err(|e| ApiError(Error::Internal(e.to_string())))
}

pub async fn list_apps(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let results: Vec<Value> = hub
        .store
        .apps()?
        .iter()
        .map(app_json)
        .collect::<Result<_, _>>()?;
    ok_json(json!({"results": results}))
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
    let client_kind = match body.get("client_kind").and_then(Value::as_str) {
        Some(raw) => homestead_core::ClientKind::parse(raw)?,
        None => homestead_core::ClientKind::App,
    };
    let app = hub.store.create_app_with_kind(
        q.id.as_deref(),
        field(&body, "display_name")?,
        scopes,
        client_kind,
    )?;
    hub.store.log_auth(&who.path(), "app.create", &app.path)?;
    ok_json(app)
}

pub async fn get_app(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    ok_json(app_json(&hub.store.app(&id)?)?)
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

pub async fn app_method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    if let Some((id, method)) = id_method.split_once(':') {
        if let Some(res) = hub
            .extensions
            .dispatch_app_method(&hub, &who, id, method, &body)
            .await
        {
            return res;
        }
    }
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    match id_method.split_once(':') {
        Some((id, "issueToken")) => {
            let opts = crate::permissions::parse_issue_token_options(&body)?;
            let token = hub.store.issue_app_token_with_options(id, opts)?;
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

// Devices and passkeys (unified for `users/{id}` and `superusers/{id}`)

pub async fn list_user_devices(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let account = format!("users/{id}");
    self_or_admin(&who, &account)?;
    ok_json(json!({"results": hub.store.devices(&account)?}))
}

pub async fn remove_user_device(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((uid, id)): Path<(String, String)>,
) -> ApiResult {
    let account = format!("users/{uid}");
    self_or_admin(&who, &account)?;
    hub.store.remove_device(&account, &id)?;
    hub.store
        .log_auth(&who.path(), "device.remove", &format!("{account}/devices/{id}"))?;
    ok_json(json!({}))
}

pub async fn list_superuser_devices(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let account = format!("superusers/{id}");
    self_or_admin(&who, &account)?;
    ok_json(json!({"results": hub.store.devices(&account)?}))
}

pub async fn remove_superuser_device(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((su_id, id)): Path<(String, String)>,
) -> ApiResult {
    let account = format!("superusers/{su_id}");
    self_or_admin(&who, &account)?;
    hub.store.remove_device(&account, &id)?;
    hub.store
        .log_auth(&who.path(), "device.remove", &format!("{account}/devices/{id}"))?;
    ok_json(json!({}))
}

pub async fn list_user_passkeys(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let account = format!("users/{id}");
    self_or_admin(&who, &account)?;
    ok_json(json!({"results": hub.store.passkeys(&account)?}))
}

pub async fn delete_user_passkey(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((uid, id)): Path<(String, String)>,
) -> ApiResult {
    let account = format!("users/{uid}");
    self_or_admin(&who, &account)?;
    hub.store.delete_passkey(&account, &id)?;
    hub.store.log_auth(
        &who.path(),
        "passkey.remove",
        &format!("{account}/passkeys/{id}"),
    )?;
    ok_json(json!({}))
}

pub async fn list_superuser_passkeys(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let account = format!("superusers/{id}");
    self_or_admin(&who, &account)?;
    ok_json(json!({"results": hub.store.passkeys(&account)?}))
}

pub async fn delete_superuser_passkey(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((su_id, id)): Path<(String, String)>,
) -> ApiResult {
    let account = format!("superusers/{su_id}");
    self_or_admin(&who, &account)?;
    hub.store.delete_passkey(&account, &id)?;
    hub.store.log_auth(
        &who.path(),
        "passkey.remove",
        &format!("{account}/passkeys/{id}"),
    )?;
    ok_json(json!({}))
}

/// `GET /v1/auth/passkeys` — lists passkeys for the currently signed-in account.
pub async fn list_my_passkeys(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    if !matches!(who, Principal::Superuser { .. } | Principal::User { .. }) {
        return Err(ApiError(Error::PermissionDenied(
            "sign in as a user or superuser to manage passkeys".into(),
        )));
    }
    ok_json(json!({"results": hub.store.passkeys(&who.path())?}))
}

/// `DELETE /v1/auth/passkeys/{id}` — removes a passkey for the currently signed-in account.
pub async fn delete_my_passkey(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    if !matches!(who, Principal::Superuser { .. } | Principal::User { .. }) {
        return Err(ApiError(Error::PermissionDenied(
            "sign in as a user or superuser to manage passkeys".into(),
        )));
    }
    let account = who.path();
    hub.store.delete_passkey(&account, &id)?;
    hub.store.log_auth(
        &account,
        "passkey.remove",
        &format!("{account}/passkeys/{id}"),
    )?;
    ok_json(json!({}))
}

/// `POST /v1/auth/passkeys:startRegistration`
pub async fn start_my_passkey_registration(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    if !matches!(who, Principal::Superuser { .. } | Principal::User { .. }) {
        return Err(ApiError(Error::PermissionDenied(
            "sign in as a user or superuser to register a passkey".into(),
        )));
    }
    let body = if body.is_empty() {
        json!({})
    } else {
        crate::parse_json(&body)?
    };
    let target = body
        .get("principal")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| who.path());
    account_method(&hub, &who, &target, "startPasskeyRegistration", &body)
}

/// `POST /v1/auth/passkeys:finishRegistration`
pub async fn finish_my_passkey_registration(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    if !matches!(who, Principal::Superuser { .. } | Principal::User { .. }) {
        return Err(ApiError(Error::PermissionDenied(
            "sign in as a user or superuser to register a passkey".into(),
        )));
    }
    let body = crate::parse_json(&body)?;
    let target = body
        .get("principal")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| who.path());
    account_method(&hub, &who, &target, "finishPasskeyRegistration", &body)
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

pub fn redirect(location: &str) -> ApiResult {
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

pub fn percent_encode(s: &str) -> String {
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
pub fn prefers_html_redirect(headers: &HeaderMap) -> bool {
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
pub fn sign_in_redirect(hub: &Hub, next_path: &str) -> ApiResult {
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
pub fn app_entry_url(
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

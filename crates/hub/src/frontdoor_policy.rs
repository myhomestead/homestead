//! Centralized, default-deny security policy for traffic arriving through the
//! public front door (Relay or Cloudflare Tunnel).
//!
//! Instead of relying on individual route handlers to remember to check
//! `x-homestead-via-front-door`, every request carrying `FrontDoorClient`
//! passes through [`enforce`] before reaching any route handler:
//!
//! 1. **Permanently local-only routes** (local sign-in, device pairing,
//!    sandboxes, local CLI harnesses, OpenAI OAuth loopback, LAN CA cert,
//!    developer `sdk.d.ts`, and front-door policy weakening) are *always*
//!    rejected over the front door, regardless of policy mode.
//! 2. **Policy modes (`front_door_policy` setting):**
//!    - `apps_and_shares` *(default)*: family apps, passkey sign-in, guest
//!      invites/shares, and already-connected MCP work remotely, while the
//!      entire admin control plane (backups, restore, app install/uninstall,
//!      proposal approval, invites creation, OAuth approvals, AI/system
//!      settings) stays strictly home-network-only.
//!    - `shares_only`: only guest invites (`/i/{invite}`, `:claim`) and shared
//!      surfaces (`/v1/shares/*`, shared blobs, gated surface pages) cross the
//!      front door.
//!    - `full_remote`: opt-in remote admin access; still requires fresh
//!      WebAuthn step-up confirmation for high-impact actions and still blocks
//!      permanently local-only endpoints.
//! 3. **Time-boxed remote admin unlock:** when in `apps_and_shares`, an admin
//!    on the home network can temporarily unlock remote admin for up to 60
//!    minutes (`POST /v1/homestead/front-door:unlockRemoteAdmin`). The unlock
//!    lives strictly in memory and expires automatically.
//! 4. **App-origin gate cookies (`__Host-hs_app`):** over the front door, app
//!    origins (`<app>.apps.<host>` or `<app>--<host>`) require a valid gate
//!    cookie minted via `/_homestead/enter` from `:authorizePage` or
//!    `shares/{id}:open` (or a valid Bearer token for that app), preventing
//!    unauthenticated internet scraping of app HTML/JS/CSS and manifests.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use homestead_core::auth::hash_secret;
use homestead_core::{ids, timefmt, Error, Result};

use crate::{ApiError, AppState, Hub};

pub const SETTING_POLICY: &str = "front_door_policy";
pub const APP_GATE_COOKIE: &str = "__Host-hs_app";
pub const SUDO_TTL: Duration = Duration::from_secs(10 * 60);
const TICKET_TTL: Duration = Duration::from_secs(60);
const MAX_GATES: usize = 1024;
const MAX_TICKETS: usize = 512;
const MAX_SUDO_GRANTS: usize = 512;

/// Reserved `/v1/{segment}` names that are platform APIs rather than dynamic
/// user/app record collections.
const RESERVED_V1_SEGMENTS: &[&str] = &[
    "homestead",
    "sessions",
    "apps",
    "invites",
    "device-pairings",
    "backups",
    "changes",
    "access-log",
    "auth-events",
    "blobs",
    "shares",
    "types",
    "bindings",
    "examples",
    "registry",
    "oauth-requests",
    "app-approvals",
    "agent-connections",
    "agent-tasks",
    "agent-runs",
    "sandboxes",
    "proposals",
    "ai",
    "groups",
    "grants",
    "permissions",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyMode {
    /// Default: family apps, sign-in, guest shares, and connected MCP work
    /// remotely; the admin control plane stays strictly local/home-network.
    AppsAndShares,
    /// Maximum isolation: only guest invites and shared surfaces cross the
    /// front door.
    SharesOnly,
    /// Explicit opt-in: remote admin allowed (still subject to step-up passkey
    /// confirmation and permanently local-only blocks).
    FullRemote,
}

impl PolicyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AppsAndShares => "apps_and_shares",
            Self::SharesOnly => "shares_only",
            Self::FullRemote => "full_remote",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "apps_and_shares" => Ok(Self::AppsAndShares),
            "shares_only" => Ok(Self::SharesOnly),
            "full_remote" => Ok(Self::FullRemote),
            other => Err(Error::invalid(format!(
                "front_door_policy must be \"apps_and_shares\", \"shares_only\", or \"full_remote\" (got \"{other}\")"
            ))),
        }
    }

    pub fn load(hub: &Hub) -> Self {
        hub.store
            .setting(SETTING_POLICY)
            .ok()
            .flatten()
            .and_then(|s| Self::parse(&s).ok())
            .unwrap_or(Self::AppsAndShares)
    }
}

struct AppGateTicket {
    app_id: String,
    ttl: Duration,
    created: Instant,
}

struct AppGateGrant {
    app_id: String,
    expires: Instant,
}

struct RemoteAdminUnlock {
    expires_instant: Instant,
    expires_rfc3339: String,
}

/// In-memory front-door security state held on [`Hub`].
#[derive(Default)]
pub struct PolicyState {
    remote_admin_unlock: Mutex<Option<RemoteAdminUnlock>>,
    sudo_grants: Mutex<HashMap<String, Instant>>,
    app_tickets: Mutex<HashMap<String, AppGateTicket>>,
    app_gates: Mutex<HashMap<String, AppGateGrant>>,
}

impl PolicyState {
    /// Temporarily unlocks remote admin for `minutes` (1..=60), or locks it
    /// immediately if `minutes == 0`. Returns the RFC 3339 expiry if unlocked.
    pub fn set_remote_admin_unlock(&self, minutes: u64) -> Option<String> {
        let mut guard = self.remote_admin_unlock.lock().expect("policy lock");
        if minutes == 0 {
            *guard = None;
            return None;
        }
        let clamped = minutes.clamp(1, 60);
        let secs = clamped * 60;
        let rfc = timefmt::after(secs as i64);
        *guard = Some(RemoteAdminUnlock {
            expires_instant: Instant::now() + Duration::from_secs(secs),
            expires_rfc3339: rfc.clone(),
        });
        Some(rfc)
    }

    pub fn remote_admin_until(&self) -> Option<String> {
        let mut guard = self.remote_admin_unlock.lock().expect("policy lock");
        if let Some(u) = guard.as_ref() {
            if Instant::now() < u.expires_instant {
                return Some(u.expires_rfc3339.clone());
            }
        }
        *guard = None;
        None
    }

    pub fn is_remote_admin_unlocked(&self) -> bool {
        self.remote_admin_until().is_some()
    }

    /// Records a fresh WebAuthn step-up confirmation bound to a specific
    /// session token (stored by SHA-256 hash).
    pub fn grant_step_up(&self, raw_token: &str) -> String {
        let mut map = self.sudo_grants.lock().expect("sudo lock");
        map.retain(|_, t| t.elapsed() < SUDO_TTL);
        if map.len() >= MAX_SUDO_GRANTS {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, t)| **t)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(hash_secret(raw_token), Instant::now());
        timefmt::after(SUDO_TTL.as_secs() as i64)
    }

    /// Returns whether `raw_token` has an active step-up confirmation.
    pub fn has_step_up(&self, raw_token: &str) -> bool {
        let mut map = self.sudo_grants.lock().expect("sudo lock");
        let h = hash_secret(raw_token);
        match map.get(&h) {
            Some(t) if t.elapsed() < SUDO_TTL => true,
            Some(_) => {
                map.remove(&h);
                false
            }
            None => false,
        }
    }

    /// Remaining RFC 3339 expiry timestamp for an active step-up grant, if any.
    pub fn step_up_until(&self, raw_token: &str) -> Option<String> {
        let map = self.sudo_grants.lock().expect("sudo lock");
        let t = map.get(&hash_secret(raw_token))?;
        let elapsed = t.elapsed();
        if elapsed >= SUDO_TTL {
            return None;
        }
        let rem = (SUDO_TTL - elapsed).as_secs() as i64;
        Some(timefmt::after(rem.max(1)))
    }

    /// Revokes any step-up grant for a session token (e.g. on sign-out).
    pub fn clear_step_up(&self, raw_token: &str) {
        self.sudo_grants
            .lock()
            .expect("sudo lock")
            .remove(&hash_secret(raw_token));
    }

    /// Mints a short-lived single-use ticket that `/_homestead/enter` on an
    /// app origin exchanges for an `HttpOnly; Secure` app-origin gate cookie.
    pub fn issue_app_ticket(&self, app_id: &str, ttl_secs: u64) -> String {
        let ticket = ids::random(24);
        let mut map = self.app_tickets.lock().expect("app tickets lock");
        map.retain(|_, v| v.created.elapsed() < TICKET_TTL);
        if map.len() >= MAX_TICKETS {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, v)| v.created)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(
            ticket.clone(),
            AppGateTicket {
                app_id: app_id.to_string(),
                ttl: Duration::from_secs(ttl_secs.clamp(60, 24 * 3600)),
                created: Instant::now(),
            },
        );
        ticket
    }

    /// Consumes a single-use ticket on `app_id` and returns `(cookie_value, ttl_secs)`.
    pub fn consume_app_ticket(&self, app_id: &str, ticket: &str) -> Option<(String, u64)> {
        let entry = {
            let mut map = self.app_tickets.lock().expect("app tickets lock");
            let e = map.remove(ticket)?;
            if e.created.elapsed() >= TICKET_TTL || e.app_id != app_id {
                return None;
            }
            e
        };
        let gate_val = ids::random(32);
        let ttl_secs = entry.ttl.as_secs();
        let mut gates = self.app_gates.lock().expect("app gates lock");
        let now = Instant::now();
        gates.retain(|_, g| g.expires > now);
        if gates.len() >= MAX_GATES {
            if let Some(oldest) = gates
                .iter()
                .min_by_key(|(_, g)| g.expires)
                .map(|(k, _)| k.clone())
            {
                gates.remove(&oldest);
            }
        }
        gates.insert(
            hash_secret(&gate_val),
            AppGateGrant {
                app_id: app_id.to_string(),
                expires: now + entry.ttl,
            },
        );
        Some((gate_val, ttl_secs))
    }

    /// Checks whether `cookie_val` is a live app-origin gate cookie for `app_id`.
    pub fn check_app_gate(&self, app_id: &str, cookie_val: &str) -> bool {
        let mut gates = self.app_gates.lock().expect("app gates lock");
        let h = hash_secret(cookie_val);
        let now = Instant::now();
        match gates.get(&h) {
            Some(g) if g.expires > now && g.app_id == app_id => true,
            Some(g) if g.expires <= now => {
                gates.remove(&h);
                false
            }
            _ => false,
        }
    }
}

/// Extracts the `__Host-hs_app` gate cookie from request headers.
pub fn app_gate_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == APP_GATE_COOKIE)
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
}

/// Returns `true` for routes that are ALWAYS blocked over the front door,
/// regardless of policy mode (even `full_remote`).
fn is_permanently_local_only(method: &Method, path: &str, host: &str) -> bool {
    if matches!(
        crate::hosts::classify(host),
        crate::hosts::Host::Preview { .. }
    ) {
        return true;
    }
    if path == "/_homestead/sdk.d.ts" || path == "/_homestead/homestead.d.ts" {
        return true;
    }
    if path == "/v1/sessions:localSignIn" {
        return true;
    }
    if path == "/v1/device-pairings" || path.starts_with("/v1/device-pairings/") {
        return true;
    }
    if path == "/v1/homestead/lan-https/ca.crt" {
        return true;
    }
    if path.starts_with("/v1/homestead/ai-settings/openai-signin") {
        return true;
    }
    if path == "/v1/homestead/app-storage-settings" && *method != Method::GET {
        return true;
    }
    if path == "/v1/homestead/agent-harnesses"
        || path == "/v1/agent-runs"
        || path.starts_with("/v1/agent-runs/")
    {
        return true;
    }
    if path.starts_with("/v1/agent-tasks/")
        && (path.ends_with(":run") || path.ends_with(":mcpGrant"))
    {
        return true;
    }
    if path == "/v1/sandboxes"
        || path.starts_with("/v1/sandboxes/")
        || path.starts_with("/sandboxes/")
    {
        return true;
    }
    // Front-door security policy, unlock, setup, removal, token checks, and
    // mTLS client-certificate enrollment can NEVER happen through the front door.
    if path == "/v1/homestead/front-door:unlockRemoteAdmin"
        || path == "/v1/homestead/front-door:setUp"
        || path == "/v1/homestead/front-door:remove"
        || path == "/v1/homestead/front-door:checkToken"
        || path == "/v1/homestead:restoreFromFolder"
        || path == "/v1/sessions/current:issueClientCert"
        || (path == "/v1/homestead/front-door" && *method != Method::GET)
    {
        return true;
    }
    false
}

/// Returns `true` for routes allowed in `shares_only` mode.
fn allowed_in_shares_only(method: &Method, path: &str, host: &str) -> bool {
    if crate::pages::app_from_host(host).is_some() {
        return *method == Method::GET;
    }
    if *method == Method::GET {
        if path.starts_with("/i/")
            || matches!(
                path,
                "/" | "/index.html"
                    | "/.well-known/apple-app-site-association"
                    | "/.well-known/assetlinks.json"
                    | "/console/app.js"
                    | "/console/style.css"
                    | "/console/art/home-hearth.jpg"
                    | "/console/art/studio-atelier.jpg"
                    | "/console/art/welcome-doorway.jpg"
                    | "/sw.js"
                    | "/manifest.webmanifest"
                    | "/icon.svg"
                    | "/apple-touch-icon.png"
                    | "/v1/homestead"
                    | "/v1/sessions/current"
            )
        {
            return true;
        }
        // Per-app Universal Link / App Link invite landing pages (`/apps/{app_id}/i/{invite}`).
        if let Some(rest) = path.strip_prefix("/apps/") {
            let mut parts = rest.split('/');
            if let (Some(app_id), Some("i"), Some(invite), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            {
                if !app_id.is_empty() && !invite.is_empty() {
                    return true;
                }
            }
        }
        if path.starts_with("/v1/shares/")
            && (path.ends_with(":open") || path.ends_with(":content"))
        {
            return true;
        }
        if let Some(rest) = path.strip_prefix("/v1/blobs/") {
            return !rest.is_empty() && !rest.contains('/');
        }
    }
    if *method == Method::HEAD {
        if let Some(rest) = path.strip_prefix("/v1/blobs/") {
            return rest.ends_with(":download") && !rest.contains('/');
        }
    }
    if *method == Method::POST {
        if path.starts_with("/v1/invites/")
            && (path.ends_with(":claim") || path.ends_with(":claimForApp"))
        {
            return true;
        }
        if path.starts_with("/v1/shares/") && path.ends_with(":respond") {
            return true;
        }
    }
    false
}

/// Returns `true` if `path` is a generic record collection endpoint
/// (`/v1/{collection}`, `/v1/{collection}/{id}`, `/v1/{collection}/{id}/revisions`,
/// or `POST /v1/{collection}/{id}:undelete`) for `people` or an actually
/// registered household collection. Unregistered/unknown routes fail closed.
fn is_record_collection_route(hub: Option<&Hub>, method: &Method, path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/v1/") else {
        return false;
    };
    let mut parts = rest.split('/');
    let Some(coll) = parts.next() else {
        return false;
    };
    if coll.is_empty() || coll.contains(':') || RESERVED_V1_SEGMENTS.contains(&coll) {
        return false;
    }
    if coll != "people" {
        if let Some(h) = hub {
            let known_collection = h.store.collection(coll).is_ok();
            let known_binding_alias = !known_collection
                && h.store
                    .bindings(None, None)
                    .ok()
                    .is_some_and(|bs| bs.iter().any(|b| b.app_collection == coll));
            if !known_collection && !known_binding_alias {
                return false;
            }
        } else if !homestead_core::schema::is_valid_collection_ref(coll) {
            return false;
        }
    }
    match (parts.next(), parts.next(), parts.next()) {
        // `/v1/{collection}`
        (None, None, None) => matches!(*method, Method::GET | Method::POST),
        // `/v1/{collection}/{id}` or `/v1/{collection}/{id}:{method}`
        (Some(id), None, None) if !id.is_empty() => {
            if let Some((_, custom)) = id.split_once(':') {
                if *method != Method::POST {
                    return false;
                }
                if custom == "undelete" {
                    return true;
                }
                // People may register passkeys on their own phones remotely,
                // while `:revokeAllAccess` stays in the admin control plane.
                coll == "people"
                    && matches!(
                        custom,
                        "startPasskeyRegistration" | "finishPasskeyRegistration"
                    )
            } else {
                matches!(
                    *method,
                    Method::GET | Method::PATCH | Method::DELETE
                )
            }
        }
        // `/v1/{collection}/{id}/revisions`
        (Some(id), Some("revisions"), None) if !id.is_empty() => *method == Method::GET,
        // `/v1/people/{id}/devices` or `/v1/people/{id}/passkeys` (read-only self view)
        (Some(id), Some("devices" | "passkeys"), None) if !id.is_empty() && coll == "people" => {
            *method == Method::GET
        }
        _ => false,
    }
}

/// Returns `true` for routes explicitly allowed in `apps_and_shares` (the
/// default safe policy: family apps, sign-in, guest shares, and connected MCP,
/// with the admin control plane kept strictly home-network-only).
fn allowed_in_apps_and_shares(hub: Option<&Hub>, method: &Method, path: &str, host: &str) -> bool {
    if allowed_in_shares_only(method, path, host) {
        return true;
    }
    if is_record_collection_route(hub, method, path) {
        return true;
    }
    // Sign-in, passkey step-up, recovery (still gated by allow_remote_recovery), sign-out
    if *method == Method::POST
        && matches!(
            path,
            "/v1/sessions:startPasskeySignIn"
                | "/v1/sessions:finishPasskeySignIn"
                | "/v1/sessions:signOut"
                | "/v1/sessions:recover"
                | "/v1/sessions:startStepUp"
                | "/v1/sessions:finishStepUp"
        )
    {
        return true;
    }
    if *method == Method::GET && path.starts_with("/v1/sessions/") {
        return true;
    }

    // Family app usage, shares, blobs, sync, AI inference, and read-only
    // permissions/grants/groups inspection. All mutations to grants, groups,
    // collection member_default, and guest invites stay strictly home-network-only
    // in `apps_and_shares`.
    if *method == Method::GET
        && matches!(
            path,
            "/v1/types"
                | "/v1/bindings"
                | "/v1/apps"
                | "/v1/shares"
                | "/v1/changes"
                | "/v1/blobs"
                | "/v1/ai/capabilities"
                | "/v1/proposals"
                | "/v1/agent-tasks"
                | "/v1/agent-connections"
                | "/v1/homestead:connectCode"
                | "/v1/homestead/nav"
                | "/v1/search"
                | "/v1/inbox"
                | "/v1/inbox/handlers"
                | "/v1/permissions"
                | "/v1/grants"
                | "/v1/groups"
        )
    {
        return true;
    }
    if *method == Method::GET {
        if let Some(rest) = path.strip_prefix("/v1/grants/") {
            if !rest.is_empty() && !rest.contains('/') && !rest.contains(':') {
                return true;
            }
        }
        if let Some(rest) = path.strip_prefix("/v1/groups/") {
            if !rest.is_empty() && !rest.contains('/') && !rest.contains(':') {
                return true;
            }
        }
        if let Some(rest) = path.strip_prefix("/v1/types/") {
            if !rest.is_empty() && !rest.contains('/') && !rest.contains(':') {
                return true;
            }
        }
        if let Some(rest) = path.strip_prefix("/v1/inbox/") {
            if !rest.is_empty() && !rest.contains('/') && !rest.contains(':') {
                return true;
            }
        }
    }
    if *method == Method::POST
        && matches!(
            path,
            "/v1/blobs"
                | "/v1/blobs:exportZip"
                | "/v1/ai:generate"
                | "/v1/proposals"
                | "/v1/agent-tasks"
                | "/v1/inbox"
        )
    {
        return true;
    }
    if let Some(rest) = path.strip_prefix("/v1/inbox/") {
        if !rest.is_empty()
            && !rest.contains('/')
            && *method == Method::POST
            && (rest.ends_with(":route")
                || rest.ends_with(":undo")
                || rest.ends_with(":dismiss"))
        {
            return true;
        }
    }
    if let Some(rest) = path.strip_prefix("/v1/ingest/") {
        if !rest.is_empty() && !rest.contains('/') && !rest.contains(':') && *method == Method::POST
        {
            return true;
        }
    }
    if let Some(rest) = path.strip_prefix("/v1/apps/") {
        if let Some((id, sub)) = rest.split_once('/') {
            if !id.is_empty() {
                if sub == "state" && matches!(*method, Method::GET | Method::PATCH) {
                    return true;
                }
                if sub == "runs" && *method == Method::GET {
                    return true;
                }
                if sub == "native-links" && *method == Method::GET {
                    return true;
                }
            }
        } else if !rest.is_empty() {
            if rest.ends_with(":authorizePage") && *method == Method::GET {
                return true;
            }
            if (rest.ends_with(":runHandler") || rest.ends_with(":publishSurface"))
                && *method == Method::POST
            {
                return true;
            }
            if !rest.contains(':') && *method == Method::GET {
                return true;
            }
        }
    }
    if let Some(rest) = path.strip_prefix("/v1/shares/") {
        if !rest.is_empty() && !rest.contains('/') && !rest.contains(':') && *method == Method::GET
        {
            return true;
        }
    }
    if let Some(rest) = path.strip_prefix("/v1/blobs/") {
        if !rest.is_empty() && !rest.contains('/') {
            if *method == Method::DELETE && !rest.contains(':') {
                return true;
            }
            if *method == Method::POST && rest.ends_with(":inspect") {
                return true;
            }
        }
    }
    if let Some(rest) = path.strip_prefix("/v1/proposals/") {
        if !rest.is_empty() && !rest.contains('/') && !rest.contains(':') && *method == Method::GET
        {
            return true;
        }
    }
    if let Some(rest) = path.strip_prefix("/v1/agent-connections/") {
        if !rest.is_empty() && !rest.contains('/') && *method == Method::DELETE {
            return true;
        }
    }

    // Inbound MCP & OAuth token lifecycle. `:approve` is allowed here so cloud
    // AI clients (claude.ai, chatgpt.com) can complete OAuth over a front door,
    // and is gated by `requires_step_up_over_front_door` (fresh passkey step-up).
    if *method == Method::GET
        && matches!(
            path,
            "/.well-known/oauth-protected-resource"
                | "/.well-known/oauth-protected-resource/mcp"
                | "/.well-known/oauth-authorization-server"
                | "/oauth/authorize"
                | "/mcp"
        )
    {
        return true;
    }
    if *method == Method::POST
        && matches!(
            path,
            "/oauth/register" | "/oauth/token" | "/oauth/revoke" | "/mcp"
        )
    {
        return true;
    }
    if *method == Method::DELETE && path == "/mcp" {
        return true;
    }
    if let Some(rest) = path.strip_prefix("/v1/oauth-requests/") {
        if !rest.is_empty() && !rest.contains('/') {
            if !rest.contains(':') && *method == Method::GET {
                return true;
            }
            if (rest.ends_with(":approve") || rest.ends_with(":deny")) && *method == Method::POST {
                return true;
            }
        }
    }

    false
}

/// High-impact routes that require fresh WebAuthn step-up confirmation when
/// invoked through the front door (in `full_remote` mode or timed unlock).
fn requires_step_up_over_front_door(method: &Method, path: &str) -> bool {
    if matches!(
        (method, path),
        (&Method::POST, "/v1/homestead:backup")
            | (&Method::POST, "/v1/homestead:createRecoveryKey")
            | (&Method::POST, "/v1/homestead:restore")
            | (&Method::POST, "/v1/apps:install")
            | (&Method::POST, "/v1/apps:installExample")
            | (&Method::POST, "/v1/invites")
            | (&Method::PATCH, "/v1/homestead/ai-settings")
            | (&Method::PATCH, "/v1/homestead/backup-settings")
    ) {
        return true;
    }
    if *method == Method::GET && path.starts_with("/v1/backups/") {
        return true;
    }
    if let Some(rest) = path.strip_prefix("/v1/apps/") {
        if !rest.contains('/')
            && ((*method == Method::DELETE && !rest.contains(':'))
                || (*method == Method::POST
                    && (rest.ends_with(":issueToken")
                        || rest.ends_with(":rollback")
                        || rest.ends_with(":inviteGuest")
                        || rest.ends_with(":syncFromDisk"))))
        {
            return true;
        }
        if *method == Method::PATCH && (rest.ends_with("/ai-policy") || rest.ends_with("/native-links")) {
            return true;
        }
    }
    if matches!(*method, Method::POST | Method::PATCH | Method::DELETE)
        && (path == "/v1/grants"
            || path.starts_with("/v1/grants/")
            || path == "/v1/groups"
            || path.starts_with("/v1/groups/"))
    {
        return true;
    }
    if *method == Method::PATCH && path.starts_with("/v1/types/") {
        return true;
    }
    if *method == Method::POST
        && path.starts_with("/v1/proposals/")
        && (path.ends_with(":approve") || path.ends_with(":revert"))
    {
        return true;
    }
    if *method == Method::POST
        && path.starts_with("/v1/oauth-requests/")
        && path.ends_with(":approve")
    {
        return true;
    }
    if *method == Method::POST
        && path.starts_with("/v1/app-approvals/")
        && path.ends_with(":approve")
    {
        return true;
    }
    if *method == Method::POST
        && path.starts_with("/v1/people/")
        && path.ends_with(":revokeAllAccess")
    {
        return true;
    }
    if *method == Method::DELETE
        && path.starts_with("/v1/people/")
        && path.contains("/passkeys/")
    {
        return true;
    }
    false
}

/// Axum middleware enforcing the default-deny front-door policy and remote
/// step-up passkey confirmation.
pub async fn enforce(State(hub): State<AppState>, req: Request, next: Next) -> Response {
    let via_front_door = req.headers().get("x-homestead-via-front-door").is_some();
    if !via_front_door {
        return next.run(req).await;
    }

    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if is_permanently_local_only(&method, &path, &host) {
        if path == "/_homestead/sdk.d.ts" || path == "/_homestead/homestead.d.ts" {
            return (StatusCode::NOT_FOUND, "not found").into_response();
        }
        let msg = if path == "/v1/sessions:localSignIn" {
            "local sign-in only works on this computer"
        } else {
            "this action is only available on your home network or this computer, not through the front door"
        };
        return ApiError(Error::PermissionDenied(msg.into())).into_response();
    }

    let configured = PolicyMode::load(&hub);
    let effective = if configured == PolicyMode::AppsAndShares
        && hub.front_door_policy.is_remote_admin_unlocked()
    {
        PolicyMode::FullRemote
    } else {
        configured
    };

    let allowed = match effective {
        PolicyMode::SharesOnly => allowed_in_shares_only(&method, &path, &host),
        PolicyMode::AppsAndShares => allowed_in_apps_and_shares(Some(&hub), &method, &path, &host),
        PolicyMode::FullRemote => true,
    };

    if !allowed {
        let msg = match effective {
            PolicyMode::SharesOnly => {
                "your front door is set to guest shares only; sign in from your home network for full access"
            }
            PolicyMode::AppsAndShares => {
                "admin controls are restricted to your home network by your front-door security policy"
            }
            PolicyMode::FullRemote => "not allowed through the front door",
        };
        return ApiError(Error::PermissionDenied(msg.into())).into_response();
    }

    // In `full_remote` (or timed remote-admin unlock), require a fresh passkey
    // step-up confirmation for high-impact exfiltration or control-plane actions.
    if requires_step_up_over_front_door(&method, &path) {
        let raw_token = crate::auth::raw_token(req.headers());
        match raw_token {
            Some(tok) if hub.front_door_policy.has_step_up(tok) => {}
            Some(_) => {
                return ApiError(Error::PermissionDenied(
                    "step_up_required: confirm with your passkey before running this sensitive action remotely".into(),
                ))
                .into_response();
            }
            // Let the route handler emit the standard 401 Unauthenticated if no token is present.
            None => {}
        }
    }

    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permanently_local_only_blocks_high_risk_surfaces() {
        assert!(is_permanently_local_only(
            &Method::POST,
            "/v1/sessions:localSignIn",
            "ellis.front.test"
        ));
        assert!(is_permanently_local_only(
            &Method::GET,
            "/v1/device-pairings",
            "ellis.front.test"
        ));
        assert!(is_permanently_local_only(
            &Method::GET,
            "/_homestead/sdk.d.ts",
            "chores.apps.ellis.front.test"
        ));
        assert!(is_permanently_local_only(
            &Method::GET,
            "/sandboxes/sb1/v1/people",
            "ellis.front.test"
        ));
        assert!(is_permanently_local_only(
            &Method::GET,
            "/",
            "chores--sb1.apps.ellis.front.test"
        ));
        assert!(is_permanently_local_only(
            &Method::PATCH,
            "/v1/homestead/front-door",
            "ellis.front.test"
        ));
        assert!(is_permanently_local_only(
            &Method::POST,
            "/v1/homestead/front-door:unlockRemoteAdmin",
            "ellis.front.test"
        ));
    }

    #[test]
    fn apps_and_shares_blocks_admin_control_plane_by_default() {
        // Blocked admin control plane
        for (m, p) in [
            (Method::POST, "/v1/homestead:backup"),
            (Method::GET, "/v1/backups/home.hsbackup"),
            (Method::POST, "/v1/apps:install"),
            (Method::DELETE, "/v1/apps/chores"),
            (Method::POST, "/v1/proposals/pr123:approve"),
            (Method::POST, "/v1/invites"),
            (Method::PATCH, "/v1/homestead/ai-settings"),
            (Method::GET, "/v1/auth-events"),
            (Method::POST, "/v1/people/alex:revokeAllAccess"),
            (Method::POST, "/v1/future-unlisted-admin-route"),
        ] {
            assert!(
                !allowed_in_apps_and_shares(None, &m, p, "ellis.front.test"),
                "expected {m} {p} to be blocked in apps_and_shares"
            );
        }

        // OAuth approval is reachable remotely for cloud MCP clients, but MUST
        // require fresh passkey step-up confirmation over the front door.
        assert!(allowed_in_apps_and_shares(
            None,
            &Method::POST,
            "/v1/oauth-requests/req1:approve",
            "ellis.front.test"
        ));
        assert!(requires_step_up_over_front_door(
            &Method::POST,
            "/v1/oauth-requests/req1:approve"
        ));

        // Allowed family app usage, Universal Inbox, search, nav & guest shares
        for (m, p) in [
            (Method::GET, "/v1/homestead"),
            (Method::GET, "/v1/homestead/nav"),
            (Method::GET, "/v1/search"),
            (Method::GET, "/v1/inbox"),
            (Method::GET, "/v1/inbox/handlers"),
            (Method::POST, "/v1/inbox"),
            (Method::POST, "/v1/inbox/in123:route"),
            (Method::POST, "/v1/inbox/in123:undo"),
            (Method::POST, "/v1/ingest/src123"),
            (Method::POST, "/v1/blobs:exportZip"),
            (Method::POST, "/v1/blobs/bl123:inspect"),
            (Method::POST, "/v1/apps/documents:publishSurface"),
            (Method::POST, "/v1/sessions:startPasskeySignIn"),
            (Method::GET, "/v1/apps"),
            (Method::GET, "/v1/apps/chores:authorizePage"),
            (Method::GET, "/v1/grocery_items"),
            (Method::POST, "/v1/grocery_items"),
            (Method::PATCH, "/v1/grocery_items/gr123"),
            (Method::GET, "/i/inv123"),
            (Method::POST, "/v1/invites/inv123:claim"),
            (Method::GET, "/v1/shares/sh123:open"),
            (Method::POST, "/mcp"),
        ] {
            assert!(
                allowed_in_apps_and_shares(None, &m, p, "ellis.front.test"),
                "expected {m} {p} to be allowed in apps_and_shares"
            );
        }
    }

    #[test]
    fn shares_only_blocks_family_collections_and_signin() {
        assert!(allowed_in_shares_only(
            &Method::GET,
            "/i/inv123",
            "ellis.front.test"
        ));
        assert!(allowed_in_shares_only(
            &Method::POST,
            "/v1/invites/inv123:claim",
            "ellis.front.test"
        ));
        assert!(allowed_in_shares_only(
            &Method::GET,
            "/v1/shares/sh123:open",
            "ellis.front.test"
        ));
        assert!(!allowed_in_shares_only(
            &Method::GET,
            "/v1/grocery_items",
            "ellis.front.test"
        ));
        assert!(!allowed_in_shares_only(
            &Method::POST,
            "/v1/sessions:startPasskeySignIn",
            "ellis.front.test"
        ));
        assert!(!allowed_in_shares_only(
            &Method::POST,
            "/mcp",
            "ellis.front.test"
        ));
    }
}

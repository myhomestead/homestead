//! Who is calling, and what they may do.
//!
//! Two kinds of caller:
//! - **People**, signed in with a passkey (session token) or, for guests, on
//!   a device that claimed an invite (device token). Their `role` in the
//!   `people` collection decides what they can do.
//! - **Apps**, with an app token and a fixed list of scopes the admin
//!   approved, such as `receipts:read`.
//!
//! Tokens are random strings shown once. Only their SHA-256 hash is stored.
//!
//! What each caller can see:
//! - Admins: everything.
//! - Members: household records and their own; they can't change `people`.
//! - Guests: no records. They only see shared pages, which come later.
//! - Apps: household records in the collections their scopes name.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::schema;
use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS tokens (
    id             TEXT PRIMARY KEY,
    hash           TEXT NOT NULL UNIQUE,
    kind           TEXT NOT NULL,
    principal      TEXT NOT NULL,
    device_name    TEXT,
    invite         TEXT,
    create_time    TEXT NOT NULL,
    expire_time    TEXT,
    last_used_time TEXT,
    revoke_time    TEXT
);
CREATE INDEX IF NOT EXISTS tokens_by_principal ON tokens (principal);
CREATE TABLE IF NOT EXISTS apps (
    id           TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    scopes       TEXT NOT NULL,
    extensions   TEXT NOT NULL DEFAULT '[]',
    version      TEXT,
    create_time  TEXT NOT NULL,
    delete_time  TEXT
);
CREATE TABLE IF NOT EXISTS app_grants (
    app_id      TEXT NOT NULL,
    person      TEXT NOT NULL,
    create_time TEXT NOT NULL,
    PRIMARY KEY (app_id, person)
);
CREATE TABLE IF NOT EXISTS invites (
    id             TEXT PRIMARY KEY,
    person         TEXT NOT NULL,
    share          TEXT,
    secret_hash    TEXT NOT NULL,
    max_devices    INTEGER NOT NULL,
    claimed        INTEGER NOT NULL DEFAULT 0,
    claim_end_time TEXT NOT NULL,
    create_time    TEXT NOT NULL,
    revoke_time    TEXT
);
CREATE TABLE IF NOT EXISTS passkeys (
    id             TEXT PRIMARY KEY,
    person         TEXT NOT NULL,
    display_name   TEXT NOT NULL,
    data           TEXT NOT NULL,
    create_time    TEXT NOT NULL,
    last_used_time TEXT
);
CREATE TABLE IF NOT EXISTS auth_events (
    seq    INTEGER PRIMARY KEY AUTOINCREMENT,
    time   TEXT NOT NULL,
    actor  TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS passkey_users (
    person TEXT PRIMARY KEY,
    handle TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS client_certs (
    id             TEXT PRIMARY KEY,
    person         TEXT NOT NULL,
    app_id         TEXT,
    connection_id  TEXT,
    label          TEXT NOT NULL,
    kind           TEXT NOT NULL,
    fingerprint    TEXT NOT NULL UNIQUE,
    create_time    TEXT NOT NULL,
    expire_time    TEXT NOT NULL,
    last_used_time TEXT,
    revoke_time    TEXT
);
CREATE INDEX IF NOT EXISTS client_certs_by_person ON client_certs (person);
CREATE INDEX IF NOT EXISTS client_certs_by_connection ON client_certs (connection_id);
"#;

/// A session lasts 30 days past its last use.
pub const SESSION_SECONDS: i64 = 30 * 24 * 3600;
/// Short-lived setup session expiry.
pub const SETUP_SESSION_SECONDS: i64 = 3600;

/// Default Homestead home emblem shown in the launcher, invite page, and console.
pub const DEFAULT_EMBLEM: &str = "🏡";
/// Curated safe set of Homestead emblems.
pub const ALLOWED_EMBLEMS: &[&str] = &["🏡", "🌲", "☀️", "🐝", "🌊", "🏔️", "🌻", "🦉"];
/// Default WCAG-accessible Homestead accent color (forest).
pub const DEFAULT_ACCENT_COLOR: &str = "#2f6f4e";
/// Curated WCAG-accessible Homestead accent palette (`(name, lowercase_hex)`).
pub const ALLOWED_ACCENT_COLORS: &[(&str, &str)] = &[
    ("forest", "#2f6f4e"),
    ("terracotta", "#b85437"),
    ("ocean", "#25638f"),
    ("plum", "#6d458a"),
    ("amber", "#a6631b"),
    ("slate", "#3f556b"),
];

/// Validates a Homestead emblem against the curated allowlist.
pub fn validate_emblem(raw: &str) -> Result<&'static str> {
    let trimmed = raw.trim();
    ALLOWED_EMBLEMS
        .iter()
        .copied()
        .find(|&e| e == trimmed)
        .ok_or_else(|| {
            Error::invalid(format!(
                "emblem must be one of the curated emblems: {}",
                ALLOWED_EMBLEMS.join(" ")
            ))
        })
}

/// Validates and normalizes (ASCII lowercase) a Homestead accent color against
/// the curated WCAG-accessible palette.
pub fn validate_accent_color(raw: &str) -> Result<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    ALLOWED_ACCENT_COLORS
        .iter()
        .find(|(_, hex)| *hex == lower)
        .map(|(_, hex)| *hex)
        .ok_or_else(|| {
            let allowed: Vec<&str> = ALLOWED_ACCENT_COLORS.iter().map(|(_, hex)| *hex).collect();
            Error::invalid(format!(
                "accent_color must be one of the curated palette colors: {}",
                allowed.join(", ")
            ))
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    /// Change only the caller's own `ext` fields on an existing record.
    Extend,
    Write,
}

/// Human account (`superusers/{id}` or `users/{id}`) that a delegated OAuth,
/// device, or attenuated token is acting on behalf of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActingUser {
    /// Canonical account path: `"superusers/{id}"` or `"users/{id}"`.
    pub path: String,
    pub is_superuser: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    /// Unauthenticated public caller (`anonymous`). Denied by default on every collection
    /// unless a collection's CEL policy explicitly permits the verb via `allow`.
    Anonymous,
    /// Isolated server/Console operator (`superusers/{id}`). Never appears in `users`
    /// and bypasses collection/record policies for operator administration.
    Superuser {
        id: String,
        email: String,
    },
    /// Built-in application end-user (`users/{id}`). Governed strictly by Permissions v2.
    User {
        id: String,
        email: Option<String>,
    },
    App {
        id: String,
        scopes: Vec<String>,
        /// The `ext` namespaces it may write.
        extensions: Vec<String>,
        /// Set when an OAuth/device or attenuated token acts for a signed-in human:
        /// never more than that user could do, nor more than the client was granted.
        user: Option<ActingUser>,
        /// Account paths (`users/{id}` or `superusers/{id}`) who let this client see personal records.
        granted: Vec<String>,
        /// Optional CEL constraint attached to an attenuated or constrained token.
        cel_constraint: Option<String>,
    },
}

impl Principal {
    /// The resource path recorded as the actor in the change log.
    pub fn path(&self) -> String {
        match self {
            Principal::Anonymous => "anonymous".to_string(),
            Principal::Superuser { id, .. } => format!("superusers/{id}"),
            Principal::User { id, .. } => format!("users/{id}"),
            Principal::App { id, .. } => format!("apps/{id}"),
        }
    }

    /// The acting human user path (`superusers/{id}` or `users/{id}`), even when
    /// calling through a delegated client token.
    pub fn acting_person(&self) -> Option<String> {
        match self {
            Principal::Anonymous => None,
            Principal::Superuser { id, .. } => Some(format!("superusers/{id}")),
            Principal::User { id, .. } => Some(format!("users/{id}")),
            Principal::App { user: Some(u), .. } => Some(u.path.clone()),
            Principal::App { user: None, .. } => None,
        }
    }

    pub fn is_anonymous(&self) -> bool {
        matches!(self, Principal::Anonymous)
    }

    pub fn is_superuser(&self) -> bool {
        matches!(self, Principal::Superuser { .. })
    }

    pub fn is_admin(&self) -> bool {
        matches!(self, Principal::Superuser { .. })
    }

    /// Whether this caller may read or write a collection at all.
    pub fn can(&self, access: Access, collection: &str) -> bool {
        match self {
            Principal::Anonymous => false,
            Principal::Superuser { .. } => true,
            Principal::User { .. } => collection != "users" || access == Access::Read,
            Principal::App { scopes, user, .. } => {
                let user_ok = match user {
                    Some(u) if !u.is_superuser => collection != "users" || access == Access::Read,
                    _ => true,
                };
                user_ok && scopes.iter().any(|s| scope_allows(s, access, collection))
            }
        }
    }

    /// Owners whose records this caller can see; `None` means all.
    pub fn visible_owners(&self) -> Option<Vec<String>> {
        match self {
            Principal::Anonymous => Some(Vec::new()),
            Principal::Superuser { .. } => None,
            Principal::User { id, .. } => Some(vec![
                format!("users/{id}"),
                "household".into(),
                "groups/household".into(),
            ]),
            Principal::App {
                id,
                user: None,
                granted,
                ..
            } => Some(
                [
                    "household".to_string(),
                    "groups/household".to_string(),
                    format!("apps/{id}"),
                ]
                .into_iter()
                .chain(granted.iter().cloned())
                .collect(),
            ),
            Principal::App {
                user: Some(u), ..
            } => Some(vec![
                "household".into(),
                "groups/household".into(),
                u.path.clone(),
            ]),
        }
    }

    pub fn can_see_owner(&self, owner: &str) -> bool {
        let canon = crate::schema::canonical_owner(owner);
        self.visible_owners()
            .is_none_or(|o| o.iter().any(|x| crate::schema::canonical_owner(x) == canon))
    }

    /// Fails unless this caller may do `access` on a record with `owner`.
    pub fn check(&self, access: Access, collection: &str, owner: Option<&str>) -> Result<()> {
        if !self.can(access, collection) {
            return Err(Error::PermissionDenied(format!(
                "{} can't {} {collection}",
                self.path(),
                if access == Access::Read {
                    "read"
                } else {
                    "change"
                }
            )));
        }
        if let Some(owner) = owner {
            if !self.can_see_owner(owner) {
                return Err(Error::PermissionDenied(format!(
                    "{} can't use records owned by {owner}",
                    self.path()
                )));
            }
        }
        Ok(())
    }

    /// Apps may only write their own `ext.<namespace>` fields. People may
    /// write any.
    pub fn check_ext(&self, body: &Value) -> Result<()> {
        let Principal::App { id, extensions, .. } = self else {
            return Ok(());
        };
        if let Some(ext) = body.get("ext").and_then(Value::as_object) {
            for ns in ext.keys() {
                if !extensions.iter().any(|e| e == ns) {
                    return Err(Error::PermissionDenied(format!(
                        "apps/{id} can't change ext.{ns}; it may only write ext.{}",
                        extensions.join(", ext.")
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn require_admin(&self) -> Result<()> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(Error::PermissionDenied("only admins can do this".into()))
        }
    }

    pub fn require_superuser(&self) -> Result<()> {
        if self.is_superuser() {
            Ok(())
        } else {
            Err(Error::PermissionDenied(
                "only superusers can do this".into(),
            ))
        }
    }

    /// Checks whether the caller explicitly holds `scope` (for capability
    /// scopes such as `"ai:use"` or `"ai:vision"` that must NEVER be matched
    /// by wildcards like `*:*` or `*:read`). Admins always pass; apps pass
    /// only when not acting for a guest and `scopes` contains `scope` verbatim.
    pub fn has_exact_scope(&self, scope: &str) -> bool {
        match self {
            Principal::Superuser { .. } => true,
            Principal::App { scopes, .. } => scopes.iter().any(|s| s == scope),
            _ => false,
        }
    }
}

fn scope_allows(scope: &str, access: Access, collection: &str) -> bool {
    let Some((coll, level)) = scope.split_once(':') else {
        return false;
    };
    let coll_ok = coll == "*" || coll == collection;
    let level_ok = match level {
        "write" => true,
        "extend" => access != Access::Write,
        "read" | "propose" => access == Access::Read,
        _ => false,
    };
    coll_ok && level_ok
}

/// Scopes that aren't record collections: `blobs` covers files and `schema`
/// covers reading or modifying collection types.
pub const SERVICE_SCOPES: &[&str] = &["blobs", "schema"];

pub(crate) fn validate_scopes(scopes: &[String]) -> Result<()> {
    if scopes.is_empty() {
        return Err(Error::invalid(
            "an app needs at least one scope, such as receipts:read",
        ));
    }
    for scope in scopes {
        let ok = scope.split_once(':').is_some_and(|(coll, level)| {
            if coll == "ai" {
                return matches!(level, "use" | "vision");
            }
            if coll == "grants" {
                return level == "manage";
            }
            if coll == "groups" {
                return matches!(level, "read" | "write");
            }
            if coll == "proposals" {
                return matches!(level, "read" | "decide");
            }
            if coll == "blobs" {
                return matches!(
                    level,
                    "read" | "propose" | "write" | "read_referenced" | "write_referenced"
                );
            }
            if coll == "schema" {
                return matches!(level, "read" | "propose" | "write");
            }
            let record = coll == "*"
                || schema::is_valid_collection_ref(coll)
                || coll
                    .strip_suffix("/*")
                    .is_some_and(schema::is_valid_collection_ref);
            (record || SERVICE_SCOPES.contains(&coll))
                && (matches!(level, "read" | "write")
                    || (matches!(level, "propose" | "extend" | "share") && record))
        });
        if !ok {
            return Err(Error::invalid(format!(
                "scope \"{scope}\" must look like receipts:read, projects/tasks:write, projects/*:read, receipts:propose, receipts:extend, schema:propose, albums:share, grants:manage, groups:read, proposals:read, proposals:decide, blobs:read_referenced, ai:use, ai:vision, or *:read"
            )));
        }
    }
    Ok(())
}

/// Returns `true` strictly when `app_id` is an active registered `apps` row with
/// `client_kind = 'app'` and is NOT backed by an OAuth `agent_connections` entry.
/// Hook tokens (`hook-*`), attenuated user/superuser tokens (`token-*`), and
/// autonomous agents (`client_kind = 'agent'` or OAuth agents) always return `false`.
pub(crate) fn is_non_agent_app_conn(conn: &Connection, app_id: &str) -> Result<bool> {
    let kind: Option<String> = conn
        .query_row(
            "SELECT client_kind FROM apps WHERE id = ?1 AND delete_time IS NULL",
            params![app_id],
            |r| r.get(0),
        )
        .optional()?;
    if kind.as_deref() != Some("app") {
        return Ok(false);
    }
    let is_oauth_agent: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_connections WHERE app_id = ?1)",
        params![app_id],
        |r| r.get(0),
    )?;
    Ok(is_oauth_agent == 0)
}

pub fn hash_secret(secret: &str) -> String {
    Sha256::digest(secret.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn new_secret(kind: char) -> String {
    format!("hs{kind}_{}", ids::random(32))
}

#[derive(Debug, Clone, Serialize)]
pub struct App {
    pub path: String,
    pub id: String,
    pub display_name: String,
    pub scopes: Vec<String>,
    pub extensions: Vec<String>,
    /// Whether this client is a human-driven `app` or an autonomous `agent`.
    pub client_kind: crate::policy::ClientKind,
    /// The installed bundle's version; `None` for apps that only hold a token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub create_time: String,
}

/// A signed-in browser or client session.
#[derive(Debug, Clone, Serialize)]
pub struct Device {
    pub path: String,
    pub id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub create_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expire_time: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Passkey {
    pub path: String,
    pub id: String,
    pub display_name: String,
    pub create_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_time: Option<String>,
    /// The library's serialized credential. Never sent to clients.
    #[serde(skip)]
    pub data: String,
}

/// One entry in the log of sign-in and access changes.
#[derive(Debug, Clone, Serialize)]
pub struct AuthEvent {
    pub path: String,
    pub create_time: String,
    pub actor: String,
    pub action: String,
    pub target: String,
}

/// A token as handed to the caller, once.
#[derive(Debug, Clone, Serialize)]
pub struct IssuedToken {
    pub token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expire_time: Option<String>,
    pub principal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cel_constraint: Option<String>,
}

/// Options for minting an app token with optional expiry, scope subset, or CEL constraint.
#[derive(Debug, Clone, Default)]
pub struct IssueTokenOptions {
    pub scopes: Option<Vec<String>>,
    pub ttl_seconds: Option<i64>,
    pub expire_time: Option<String>,
    pub cel_constraint: Option<String>,
}

/// Checks whether `candidate` scope is strictly covered by at least one scope in `parent_scopes`.
pub fn scope_is_covered_by(candidate: &str, parent_scopes: &[String]) -> bool {
    let Some((c_coll, c_level)) = candidate.split_once(':') else {
        return false;
    };
    parent_scopes.iter().any(|p| {
        if p == candidate {
            return true;
        }
        let Some((p_coll, p_level)) = p.split_once(':') else {
            return false;
        };
        // Explicit capability scopes (ai:*, grants:*, groups:*, proposals:*) never match wildcards.
        if matches!(c_coll, "ai" | "grants" | "groups" | "proposals") {
            return p_coll == c_coll
                && (p_level == c_level
                    || (c_coll == "groups" && p_level == "write" && c_level == "read")
                    || (c_coll == "proposals" && p_level == "decide" && c_level == "read"));
        }
        if c_coll == "blobs" || c_coll == "schema" {
            if p_coll != c_coll {
                return false;
            }
            return level_implies(p_level, c_level);
        }
        let coll_ok = p_coll == "*" || p_coll == c_coll;
        coll_ok && level_implies(p_level, c_level)
    })
}

fn level_implies(parent: &str, child: &str) -> bool {
    if parent == child {
        return true;
    }
    match parent {
        "write" => matches!(
            child,
            "write" | "extend" | "propose" | "read" | "read_referenced" | "write_referenced"
        ),
        "extend" => matches!(child, "extend" | "propose" | "read"),
        "propose" => matches!(child, "propose" | "read"),
        "write_referenced" => matches!(child, "write_referenced" | "read_referenced"),
        _ => false,
    }
}

fn resolve_token_expiry(
    ttl_seconds: Option<i64>,
    expire_time: Option<&str>,
    parent_expire: Option<&str>,
) -> Result<Option<String>> {
    if ttl_seconds.is_some() && expire_time.is_some() {
        return Err(Error::invalid(
            "specify either ttl_seconds or expire_time, not both",
        ));
    }
    let requested = if let Some(ttl) = ttl_seconds {
        if ttl <= 0 {
            return Err(Error::invalid("ttl_seconds must be positive"));
        }
        Some(timefmt::after(ttl.min(365 * 24 * 3600)))
    } else if let Some(raw) = expire_time.map(str::trim).filter(|s| !s.is_empty()) {
        let norm = timefmt::normalize(raw)?;
        if norm.as_str() <= timefmt::now().as_str() {
            return Err(Error::invalid("expire_time must be in the future"));
        }
        Some(norm)
    } else {
        None
    };

    match (requested, parent_expire) {
        (Some(req), Some(parent)) => {
            if req.as_str() > parent {
                Ok(Some(parent.to_string()))
            } else {
                Ok(Some(req))
            }
        }
        (Some(req), None) => Ok(Some(req)),
        (None, Some(parent)) => Ok(Some(parent.to_string())),
        (None, None) => Ok(None),
    }
}

/// Validates a human account path: `users/{id}` or `superusers/{id}`.
pub fn validate_account_path(path: &str) -> Result<(&str, &str)> {
    if let Some(id) = path.strip_prefix("users/") {
        if ids::validate(id).is_ok() {
            return Ok(("users", id));
        }
    }
    if let Some(id) = path.strip_prefix("superusers/") {
        if ids::validate(id).is_ok() {
            return Ok(("superusers", id));
        }
    }
    Err(Error::invalid(format!(
        "\"{path}\" is not an account path like users/june or superusers/alex"
    )))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn issue_with_constraints(
    conn: &Connection,
    kind: &str,
    principal: &str,
    expire_time: Option<String>,
    device_name: Option<&str>,
    invite: Option<&str>,
    scopes_override: Option<Vec<String>>,
    cel_constraint: Option<String>,
) -> Result<IssuedToken> {
    let (prefix, secret) = match kind {
        "session" => ("ss", new_secret('s')),
        "superuser_session" => ("su", new_secret('x')),
        "user_session" => ("us", new_secret('u')),
        "impersonation" => ("im", new_secret('i')),
        "device" => ("dv", new_secret('d')),
        "app" => ("ak", new_secret('a')),
        "page" => ("pg", new_secret('p')),
        "share" => ("sv", new_secret('v')),
        "agent" => ("at", new_secret('o')),
        "attenuated" => ("an", new_secret('t')),
        "worker" => ("wk", format!("hbw_{}", ids::random(32))),
        "hook_invocation" => ("hi", format!("hbi_{}", ids::random(32))),
        _ => return Err(Error::Internal(format!("unknown token kind {kind}"))),
    };
    let scopes_json = scopes_override
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| Error::Internal(format!("can't serialize scopes_override: {e}")))?;
    conn.execute(
        "INSERT INTO tokens (id, hash, kind, principal, device_name, invite, create_time, expire_time, cel_constraint, scopes_override)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            ids::generate(prefix),
            hash_secret(&secret),
            kind,
            principal,
            device_name,
            invite,
            timefmt::now(),
            expire_time,
            cel_constraint,
            scopes_json
        ],
    )?;
    Ok(IssuedToken {
        token: secret,
        expire_time,
        principal: principal.to_string(),
        scopes: scopes_override,
        cel_constraint,
    })
}

fn issue(
    conn: &Connection,
    kind: &str,
    principal: &str,
    ttl: Option<i64>,
    device_name: Option<&str>,
    invite: Option<&str>,
) -> Result<IssuedToken> {
    issue_with_constraints(
        conn,
        kind,
        principal,
        ttl.map(timefmt::after),
        device_name,
        invite,
        None,
        None,
    )
}

/// Issues a short-lived hook/action invocation token carrying recursion metadata.
#[allow(clippy::too_many_arguments)]
pub(crate) fn issue_hook_invocation_token_conn(
    conn: &Connection,
    principal: &str,
    expire_time: String,
    scopes: Vec<String>,
    cel_constraint: Option<String>,
    origin_hook: &str,
    trigger_depth: u8,
) -> Result<(String, IssuedToken)> {
    let token_id = ids::generate("hi");
    let secret = format!("hbi_{}", ids::random(32));
    let scopes_json = serde_json::to_string(&scopes)
        .map_err(|e| Error::Internal(format!("can't serialize scopes: {e}")))?;
    conn.execute(
        "INSERT INTO tokens (id, hash, kind, principal, create_time, expire_time, cel_constraint, scopes_override, origin_hook, trigger_depth)
         VALUES (?1, ?2, 'hook_invocation', ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            token_id,
            hash_secret(&secret),
            principal,
            timefmt::now(),
            expire_time,
            cel_constraint,
            scopes_json,
            origin_hook,
            trigger_depth as i64,
        ],
    )?;
    Ok((
        token_id,
        IssuedToken {
            token: secret,
            expire_time: Some(expire_time),
            principal: principal.to_string(),
            scopes: Some(scopes),
            cel_constraint,
        },
    ))
}

/// Issues a token of `kind` for `principal`, for other modules.
pub(crate) fn issue_kind(
    conn: &Connection,
    kind: &str,
    principal: &str,
    ttl: Option<i64>,
) -> Result<IssuedToken> {
    issue(conn, kind, principal, ttl, None, None)
}

fn grants_for(conn: &Connection, app: &str) -> Result<Vec<String>> {
    let mut stmt =
        conn.prepare("SELECT person FROM app_grants WHERE app_id = ?1 ORDER BY person")?;
    let rows = stmt.query_map(params![app], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

fn resolve_acting_user_conn(conn: &Connection, account_path: &str) -> Result<Option<ActingUser>> {
    if let Some(su_id) = account_path.strip_prefix("superusers/") {
        if crate::auth_v2::superuser_email_conn(conn, su_id)?.is_some() {
            return Ok(Some(ActingUser {
                path: account_path.to_string(),
                is_superuser: true,
            }));
        }
        return Ok(None);
    }
    if let Some(uid) = account_path.strip_prefix("users/") {
        if crate::auth_v2::active_user_email_conn(conn, uid)?.is_some() {
            return Ok(Some(ActingUser {
                path: account_path.to_string(),
                is_superuser: false,
            }));
        }
        return Ok(None);
    }
    Ok(None)
}

impl Store {
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn needs_setup(&self) -> Result<bool> {
        Ok(self.setting("setup_time")?.is_none() && !self.has_superuser()?)
    }

    /// Resolves a bearer token to its caller, and slides its expiry forward.
    pub fn authenticate(&self, token: &str) -> Result<Principal> {
        self.authenticate_with_hook_meta(token).map(|(p, _)| p)
    }

    /// Resolves a bearer token to its caller plus any hook recursion metadata
    /// (`origin_hook`, `trigger_depth`) carried by `hook_invocation` tokens.
    pub fn authenticate_with_hook_meta(
        &self,
        token: &str,
    ) -> Result<(Principal, crate::hooks::HookTokenMeta)> {
        let unauthenticated = || Error::Unauthenticated("sign in again".into());
        let conn = self.conn();
        #[allow(clippy::type_complexity)]
        let row: Option<(
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            i64,
        )> = conn
            .query_row(
                "SELECT id, kind, principal, expire_time, cel_constraint, scopes_override,
                        origin_hook, COALESCE(trigger_depth, 0)
                 FROM tokens
                 WHERE hash = ?1 AND revoke_time IS NULL",
                params![hash_secret(token)],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )
            .optional()?;
        let (
            id,
            kind,
            principal,
            expire_time,
            cel_constraint,
            scopes_override,
            origin_hook,
            trigger_depth,
        ) = row.ok_or_else(unauthenticated)?;
        // Worker control-plane tokens (`hbw_`) are strictly isolated to worker protocol endpoints.
        if kind == "worker" {
            return Err(unauthenticated());
        }
        let now = timefmt::now();
        if expire_time.as_deref().is_some_and(|t| t <= now.as_str()) {
            return Err(unauthenticated());
        }
        let parsed_override: Option<Vec<String>> = match scopes_override {
            Some(raw) => Some(
                serde_json::from_str(&raw).map_err(|e| Error::Internal(e.to_string()))?,
            ),
            None => None,
        };

        let resolved = if let Some(su_id) = principal.strip_prefix("superusers/") {
            let email =
                crate::auth_v2::superuser_email_conn(&conn, su_id)?.ok_or_else(unauthenticated)?;
            if parsed_override.is_some() || cel_constraint.is_some() || kind == "hook_invocation" {
                // Attenuated or hook invocation tokens NEVER retain unrestricted superuser bypass.
                let effective_scopes = parsed_override.unwrap_or_else(|| {
                    vec!["*:write".into(), "blobs:write".into(), "schema:read".into()]
                });
                Principal::App {
                    id: format!("token-{id}"),
                    scopes: effective_scopes,
                    extensions: Vec::new(),
                    user: Some(ActingUser {
                        path: principal.clone(),
                        is_superuser: true,
                    }),
                    granted: Vec::new(),
                    cel_constraint,
                }
            } else {
                Principal::Superuser {
                    id: su_id.to_string(),
                    email,
                }
            }
        } else if let Some(user_id) = principal.strip_prefix("users/") {
            let email = crate::auth_v2::active_user_email_conn(&conn, user_id)?
                .ok_or_else(unauthenticated)?;
            if parsed_override.is_some() || cel_constraint.is_some() || kind == "hook_invocation" {
                let effective_scopes = parsed_override.unwrap_or_else(|| {
                    vec!["*:write".into(), "blobs:write".into(), "schema:read".into()]
                });
                Principal::App {
                    id: format!("token-{id}"),
                    scopes: effective_scopes,
                    extensions: Vec::new(),
                    user: Some(ActingUser {
                        path: principal.clone(),
                        is_superuser: false,
                    }),
                    granted: Vec::new(),
                    cel_constraint,
                }
            } else {
                Principal::User {
                    id: user_id.to_string(),
                    email,
                }
            }
        } else if principal.starts_with("hooks/") || principal.starts_with("actions/") {
            let effective_scopes = parsed_override.unwrap_or_default();
            Principal::App {
                id: format!("hook-{id}"),
                scopes: effective_scopes,
                extensions: Vec::new(),
                user: None,
                granted: Vec::new(),
                cel_constraint,
            }
        } else if let Some(app) = principal.strip_prefix("apps/") {
            let (app, acting_path) = match app.split_once('@') {
                Some((a, p)) => (a, Some(p.to_string())),
                None => (app, None),
            };
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT scopes, extensions FROM apps WHERE id = ?1 AND delete_time IS NULL",
                    params![app],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let (scopes, extensions) = row.ok_or_else(unauthenticated)?;
            let user = match acting_path {
                Some(p) => Some(resolve_acting_user_conn(&conn, &p)?.ok_or_else(unauthenticated)?),
                None => None,
            };
            let mut app_scopes: Vec<String> =
                serde_json::from_str(&scopes).map_err(|e| Error::Internal(e.to_string()))?;
            // An agent may have been allowed to read some real data, for now.
            app_scopes.extend(crate::oauth::temporary_scopes(&conn, app)?);
            // Intersect any token-level scope attenuation against the app's live scopes so
            // revoking an app scope immediately restricts attenuated tokens too.
            let scopes = match parsed_override {
                Some(over) => over
                    .into_iter()
                    .filter(|s| scope_is_covered_by(s, &app_scopes))
                    .collect(),
                None => app_scopes,
            };
            Principal::App {
                id: app.to_string(),
                scopes,
                extensions: serde_json::from_str(&extensions)
                    .map_err(|e| Error::Internal(e.to_string()))?,
                user,
                granted: grants_for(&conn, app)?,
                cel_constraint,
            }
        } else {
            return Err(unauthenticated());
        };

        let slide = match kind.as_str() {
            "superuser_session" | "user_session" => Some(SESSION_SECONDS),
            // Setup sessions keep their short expiry until a real sign-in.
            "session"
                if expire_time
                    .as_deref()
                    .is_some_and(|t| t > timefmt::after(SETUP_SESSION_SECONDS * 2).as_str()) =>
            {
                Some(SESSION_SECONDS)
            }
            _ => None,
        };
        conn.execute(
            "UPDATE tokens SET last_used_time = ?2, expire_time = COALESCE(?3, expire_time) WHERE id = ?1",
            params![id, now, slide.map(timefmt::after)],
        )?;
        Ok((
            resolved,
            crate::hooks::HookTokenMeta {
                origin_hook,
                trigger_depth: trigger_depth.clamp(0, u8::MAX as i64) as u8,
            },
        ))
    }

    /// Revokes a single token by its internal row ID (used to clean up sync invocation tokens).
    pub fn revoke_token_by_id(&self, token_id: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE tokens SET revoke_time = ?2 WHERE id = ?1 AND revoke_time IS NULL",
            params![token_id, timefmt::now()],
        )?;
        Ok(())
    }

    /// Starts a full session for an account (`superusers/{id}` or `users/{id}`), after a passkey or local sign-in.
    pub fn start_session(&self, account: &str, device_name: Option<&str>) -> Result<IssuedToken> {
        validate_account_path(account)?;
        let conn = self.conn();
        if !crate::auth_v2::account_active_conn(&conn, account)? {
            return Err(Error::NotFound(format!("{account} not found")));
        }
        issue(
            &conn,
            "session",
            account,
            Some(SESSION_SECONDS),
            device_name,
            None,
        )
    }

    /// Revokes the token itself, for signing out.
    pub fn revoke_token(&self, token: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE tokens SET revoke_time = ?2 WHERE hash = ?1 AND revoke_time IS NULL",
            params![hash_secret(token), timefmt::now()],
        )?;
        Ok(())
    }

    /// Records a sign-in or access change, such as `passkey.add`.
    pub fn log_auth(&self, actor: &str, action: &str, target: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO auth_events (time, actor, action, target) VALUES (?1, ?2, ?3, ?4)",
            params![timefmt::now(), actor, action, target],
        )?;
        Ok(())
    }

    /// Recent access changes, newest first, optionally only about `target`.
    pub fn auth_events(&self, target: Option<&str>, limit: i64) -> Result<Vec<AuthEvent>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT seq, time, actor, action, target FROM auth_events
             WHERE ?1 IS NULL OR target = ?1 OR actor = ?1
             ORDER BY seq DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![target, limit.clamp(1, 1000)], |r| {
            let seq: i64 = r.get(0)?;
            Ok(AuthEvent {
                path: format!("auth-events/e{seq}"),
                create_time: r.get(1)?,
                actor: r.get(2)?,
                action: r.get(3)?,
                target: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // Apps

    pub fn create_app(
        &self,
        id: Option<&str>,
        display_name: &str,
        scopes: Vec<String>,
    ) -> Result<App> {
        self.create_app_with_kind(id, display_name, scopes, crate::policy::ClientKind::App)
    }

    pub fn create_app_with_kind(
        &self,
        id: Option<&str>,
        display_name: &str,
        scopes: Vec<String>,
        client_kind: crate::policy::ClientKind,
    ) -> Result<App> {
        validate_scopes(&scopes)?;
        if client_kind == crate::policy::ClientKind::Agent
            && scopes.iter().any(|s| s == "proposals:decide")
        {
            return Err(Error::invalid(
                "proposals:decide cannot be granted to agent tokens; use client_kind \"app\"",
            ));
        }
        self.insert_app_row(id, display_name, scopes, client_kind)
    }

    pub(crate) fn create_agent_app(
        &self,
        id: &str,
        display_name: &str,
        scopes: Vec<String>,
    ) -> Result<App> {
        if !scopes.is_empty() {
            validate_scopes(&scopes)?;
            if scopes.iter().any(|s| s == "proposals:decide") {
                return Err(Error::invalid(
                    "proposals:decide cannot be granted to agent tokens",
                ));
            }
        }
        self.insert_app_row(Some(id), display_name, scopes, crate::policy::ClientKind::Agent)
    }

    fn insert_app_row(
        &self,
        id: Option<&str>,
        display_name: &str,
        scopes: Vec<String>,
        client_kind: crate::policy::ClientKind,
    ) -> Result<App> {
        if display_name.trim().is_empty() {
            return Err(Error::invalid("an app needs a display_name"));
        }
        let id = match id {
            Some(id) => {
                ids::validate(id)?;
                id.to_string()
            }
            None => ids::generate("ap"),
        };
        let conn = self.conn();
        let exists: Option<i64> = conn
            .query_row("SELECT 1 FROM apps WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?;
        if exists.is_some() {
            return Err(Error::AlreadyExists(format!("apps/{id} already exists")));
        }
        let now = timefmt::now();
        let extensions = vec![crate::ids::default_namespace(&id)];
        conn.execute(
            "INSERT INTO apps (id, display_name, scopes, extensions, client_kind, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                display_name.trim(),
                serde_json::to_string(&scopes).expect("json"),
                serde_json::to_string(&extensions).expect("json"),
                client_kind.as_str(),
                now
            ],
        )?;
        Ok(App {
            path: format!("apps/{id}"),
            id,
            display_name: display_name.trim().into(),
            scopes,
            extensions,
            client_kind,
            version: None,
            create_time: now,
        })
    }

    /// Updates an existing app's display_name and granted scopes.
    pub fn update_app(
        &self,
        id: &str,
        display_name: &str,
        scopes: Vec<String>,
    ) -> Result<App> {
        if display_name.trim().is_empty() {
            return Err(Error::invalid("an app needs a display_name"));
        }
        if !scopes.is_empty() {
            validate_scopes(&scopes)?;
        }
        let existing = self.app(id)?;
        let conn = self.conn();
        conn.execute(
            "UPDATE apps SET display_name = ?2, scopes = ?3 WHERE id = ?1 AND delete_time IS NULL",
            params![
                existing.id,
                display_name.trim(),
                serde_json::to_string(&scopes).expect("json"),
            ],
        )?;
        Ok(App {
            display_name: display_name.trim().to_string(),
            scopes,
            ..existing
        })
    }

    pub fn apps(&self) -> Result<Vec<App>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, display_name, scopes, extensions, version, create_time, client_kind FROM apps
             WHERE delete_time IS NULL ORDER BY create_time, id",
        )?;
        let rows = stmt.query_map([], |r| {
            let id: String = r.get(0)?;
            let scopes: String = r.get(2)?;
            let extensions: String = r.get(3)?;
            let raw_kind: String = r.get::<_, Option<String>>(6)?.unwrap_or_else(|| "app".into());
            let client_kind =
                crate::policy::ClientKind::parse(&raw_kind).unwrap_or(crate::policy::ClientKind::App);
            Ok(App {
                path: format!("apps/{id}"),
                id,
                display_name: r.get(1)?,
                scopes: serde_json::from_str(&scopes).unwrap_or_default(),
                extensions: serde_json::from_str(&extensions).unwrap_or_default(),
                client_kind,
                version: r.get(4)?,
                create_time: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Returns whether `app_id` is classified as an autonomous `agent` (either explicitly
    /// via `apps.client_kind == 'agent'` or by being backed by an OAuth `agent_connections` row).
    pub fn is_agent_app(&self, app_id: &str) -> Result<bool> {
        let conn = self.conn();
        let kind: Option<String> = conn
            .query_row(
                "SELECT client_kind FROM apps WHERE id = ?1",
                params![app_id],
                |r| r.get(0),
            )
            .optional()?;
        if kind.as_deref() == Some("agent") {
            return Ok(true);
        }
        let found: i64 = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_connections WHERE app_id = ?1)",
            params![app_id],
            |r| r.get(0),
        )?;
        Ok(found != 0)
    }

    pub fn app(&self, id: &str) -> Result<App> {
        self.apps()?
            .into_iter()
            .find(|a| a.id == id)
            .ok_or_else(|| Error::NotFound(format!("apps/{id} not found")))
    }

    /// Issues a new token for an app. It's shown once.
    pub fn issue_app_token(&self, id: &str) -> Result<IssuedToken> {
        self.issue_app_token_with_options(id, IssueTokenOptions::default())
    }

    /// Issues an app token with optional expiry, scope subset, and CEL constraint.
    pub fn issue_app_token_with_options(
        &self,
        id: &str,
        opts: IssueTokenOptions,
    ) -> Result<IssuedToken> {
        let app = self.app(id)?;
        let scopes_override = match opts.scopes {
            Some(req) => {
                validate_scopes(&req)?;
                for s in &req {
                    if !scope_is_covered_by(s, &app.scopes) {
                        return Err(Error::PermissionDenied(format!(
                            "requested scope \"{s}\" exceeds apps/{id} scopes"
                        )));
                    }
                }
                Some(req)
            }
            None => None,
        };
        let cel_constraint = match opts
            .cel_constraint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(expr) => {
                crate::policy::validate_policy_expr(expr, crate::access::RecordVerb::Update)?;
                Some(expr.to_string())
            }
            None => None,
        };
        let expire_time = resolve_token_expiry(opts.ttl_seconds, opts.expire_time.as_deref(), None)?;
        issue_with_constraints(
            &self.conn(),
            "app",
            &format!("apps/{id}"),
            expire_time,
            None,
            None,
            scopes_override,
            cel_constraint,
        )
    }

    /// Mints a strictly attenuated child token from the caller's current bearer token.
    /// Scopes must be a subset of the parent's effective scopes, expiry cannot outlive the
    /// parent token, and `cel_constraint` is monotonically AND-ed with any parent constraint.
    pub fn attenuate_token(
        &self,
        parent_token: &str,
        who: &Principal,
        opts: IssueTokenOptions,
    ) -> Result<IssuedToken> {
        let parent_row: Option<(String, Option<String>, Option<String>)> = self
            .conn()
            .query_row(
                "SELECT principal, expire_time, cel_constraint FROM tokens
                 WHERE hash = ?1 AND revoke_time IS NULL",
                params![hash_secret(parent_token)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let (parent_principal, parent_expire, parent_cel) = parent_row
            .ok_or_else(|| Error::Unauthenticated("caller token not found or revoked".into()))?;

        let scopes_override = match (who, opts.scopes) {
            (Principal::App { scopes: parent_scopes, .. }, Some(req)) => {
                validate_scopes(&req)?;
                for s in &req {
                    if !scope_is_covered_by(s, parent_scopes) {
                        return Err(Error::PermissionDenied(format!(
                            "cannot attenuate: requested scope \"{s}\" exceeds caller scopes"
                        )));
                    }
                }
                Some(req)
            }
            (Principal::App { scopes: parent_scopes, .. }, None) => Some(parent_scopes.clone()),
            (Principal::Superuser { .. }, Some(req)) => {
                validate_scopes(&req)?;
                Some(req)
            }
            (Principal::Superuser { .. }, None) => {
                Some(vec!["*:write".into(), "blobs:write".into(), "schema:read".into()])
            }
            (Principal::User { .. }, Some(req)) => {
                validate_scopes(&req)?;
                let ceiling: Vec<String> = vec![
                    "*:write".into(),
                    "blobs:write".into(),
                    "schema:read".into(),
                    "groups:read".into(),
                ];
                for s in &req {
                    if s == "users:write" {
                        return Err(Error::PermissionDenied(
                            "users cannot attenuate a token with users:write".into(),
                        ));
                    }
                    if !scope_is_covered_by(s, &ceiling) {
                        return Err(Error::PermissionDenied(format!(
                            "cannot attenuate: requested scope \"{s}\" exceeds caller permissions"
                        )));
                    }
                }
                Some(req)
            }
            (Principal::User { .. }, None) => {
                Some(vec!["*:write".into(), "blobs:write".into(), "schema:read".into()])
            }
            (Principal::Anonymous, _) => {
                return Err(Error::Unauthenticated("authentication required".into()));
            }
        };

        let new_cel = match opts
            .cel_constraint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(expr) => {
                crate::policy::validate_policy_expr(expr, crate::access::RecordVerb::Update)?;
                Some(expr.to_string())
            }
            None => None,
        };
        let combined_cel = match (parent_cel, new_cel) {
            (Some(p), Some(c)) => Some(format!("({p}) && ({c})")),
            (Some(p), None) => Some(p),
            (None, Some(c)) => Some(c),
            (None, None) => None,
        };

        let expire_time = resolve_token_expiry(
            opts.ttl_seconds.or(if opts.expire_time.is_none() { Some(3600) } else { None }),
            opts.expire_time.as_deref(),
            parent_expire.as_deref(),
        )?;

        issue_with_constraints(
            &self.conn(),
            "attenuated",
            &parent_principal,
            expire_time,
            None,
            None,
            scopes_override,
            combined_cel,
        )
    }

    /// Issues a short-lived token for an app (e.g. a single local harness run or
    /// scoped single-task MCP grant). Expiry is clamped between 60 seconds and 24 hours.
    pub fn issue_app_token_ttl(&self, id: &str, seconds: i64) -> Result<IssuedToken> {
        self.app(id)?;
        let ttl = seconds.clamp(60, 24 * 3600);
        issue(
            &self.conn(),
            "app",
            &format!("apps/{id}"),
            Some(ttl),
            None,
            None,
        )
    }

    /// Removes an API client/app and revokes all its tokens.
    pub fn delete_app(&self, id: &str) -> Result<()> {
        self.app(id)?;
        let conn = self.conn();
        let now = timefmt::now();
        conn.execute(
            "UPDATE apps SET delete_time = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        conn.execute(
            "UPDATE tokens SET revoke_time = ?2 WHERE principal = ?1 AND revoke_time IS NULL",
            params![format!("apps/{id}"), now],
        )?;
        conn.execute(
            "UPDATE client_certs SET revoke_time = ?2 WHERE app_id = ?1 AND revoke_time IS NULL",
            params![id, now],
        )?;
        conn.execute("DELETE FROM app_grants WHERE app_id = ?1", params![id])?;
        Ok(())
    }

    // Devices

    /// Signed-in sessions for an account (`users/{id}` or `superusers/{id}`).
    pub fn devices(&self, account: &str) -> Result<Vec<Device>> {
        validate_account_path(account)?;
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, kind, device_name, create_time, last_used_time, expire_time FROM tokens
             WHERE principal = ?1 AND kind IN ('session', 'superuser_session', 'user_session', 'device') AND revoke_time IS NULL
               AND (expire_time IS NULL OR expire_time > ?2)
             ORDER BY create_time DESC",
        )?;
        let rows = stmt.query_map(params![account, timefmt::now()], |r| {
            let id: String = r.get(0)?;
            Ok(Device {
                path: format!("{account}/devices/{id}"),
                id,
                kind: r.get(1)?,
                display_name: r.get(2)?,
                create_time: r.get(3)?,
                last_used_time: r.get(4)?,
                expire_time: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn remove_device(&self, account: &str, id: &str) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE tokens SET revoke_time = ?3
             WHERE principal = ?1 AND id = ?2 AND kind IN ('session', 'superuser_session', 'user_session', 'device') AND revoke_time IS NULL",
            params![account, id, timefmt::now()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("{account}/devices/{id} not found")));
        }
        Ok(())
    }

    /// Validated Homestead emblem from settings, falling back to [`DEFAULT_EMBLEM`]
    /// if missing or invalid (defense in depth against direct DB tampering).
    pub fn homestead_emblem(&self) -> Result<&'static str> {
        Ok(self
            .setting("homestead_emblem")?
            .and_then(|raw| validate_emblem(&raw).ok())
            .unwrap_or(DEFAULT_EMBLEM))
    }

    /// Validated Homestead accent color from settings, falling back to
    /// [`DEFAULT_ACCENT_COLOR`] if missing or invalid (defense in depth).
    pub fn homestead_accent_color(&self) -> Result<&'static str> {
        Ok(self
            .setting("homestead_accent_color")?
            .and_then(|raw| validate_accent_color(&raw).ok())
            .unwrap_or(DEFAULT_ACCENT_COLOR))
    }

    /// Revokes every active session, delegated token, OAuth connection, and client cert for an account.
    pub fn revoke_all_access(&self, account: &str) -> Result<()> {
        validate_account_path(account)?;
        let conn = self.conn();
        let now = timefmt::now();
        conn.execute(
            "UPDATE tokens SET revoke_time = ?2 WHERE principal = ?1 AND revoke_time IS NULL",
            params![account, now],
        )?;
        conn.execute(
            "UPDATE tokens SET revoke_time = ?2 WHERE principal LIKE 'apps/%@' || ?1 AND revoke_time IS NULL",
            params![account, now],
        )?;
        conn.execute(
            "UPDATE agent_connections SET revoke_time = ?2, refresh_hash = NULL, previous_hash = NULL
             WHERE person = ?1 AND revoke_time IS NULL",
            params![account, now],
        )?;
        conn.execute(
            "UPDATE client_certs SET revoke_time = ?2 WHERE person = ?1 AND revoke_time IS NULL",
            params![account, now],
        )?;
        Ok(())
    }

    // Passkeys

    /// A stable random handle for the account (`users/{id}` or `superusers/{id}`), which passkeys are bound to.
    pub fn passkey_handle(&self, account: &str) -> Result<String> {
        validate_account_path(account)?;
        let conn = self.conn();
        let existing: Option<String> = conn
            .query_row(
                "SELECT handle FROM passkey_users WHERE person = ?1",
                params![account],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(h) = existing {
            return Ok(h);
        }
        let handle = ids::random(32);
        conn.execute(
            "INSERT INTO passkey_users (person, handle) VALUES (?1, ?2)",
            params![account, handle],
        )?;
        Ok(handle)
    }

    /// All `(account_path, handle)` pairs with registered passkey handles, for
    /// resolving discoverable (usernameless) passkey sign-ins.
    pub fn all_passkey_users(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT person, handle FROM passkey_users")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn add_passkey(&self, account: &str, display_name: &str, data: &str) -> Result<Passkey> {
        validate_account_path(account)?;
        let conn = self.conn();
        if !crate::auth_v2::account_active_conn(&conn, account)? {
            return Err(Error::NotFound(format!("{account} not found")));
        }
        let id = ids::generate("pk");
        let now = timefmt::now();
        conn.execute(
            "INSERT INTO passkeys (id, person, display_name, data, create_time) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, account, display_name, data, now],
        )?;
        Ok(Passkey {
            path: format!("{account}/passkeys/{id}"),
            id,
            display_name: display_name.into(),
            create_time: now,
            last_used_time: None,
            data: data.into(),
        })
    }

    pub fn passkeys(&self, account: &str) -> Result<Vec<Passkey>> {
        validate_account_path(account)?;
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, display_name, data, create_time, last_used_time FROM passkeys
             WHERE person = ?1 ORDER BY create_time",
        )?;
        let rows = stmt.query_map(params![account], |r| {
            let id: String = r.get(0)?;
            Ok(Passkey {
                path: format!("{account}/passkeys/{id}"),
                id,
                display_name: r.get(1)?,
                data: r.get(2)?,
                create_time: r.get(3)?,
                last_used_time: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Saves a passkey after use: its sign counter may have changed.
    pub fn touch_passkey(&self, person: &str, id: &str, data: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE passkeys SET data = ?3, last_used_time = ?4 WHERE person = ?1 AND id = ?2",
            params![person, id, data, timefmt::now()],
        )?;
        Ok(())
    }

    pub fn delete_passkey(&self, person: &str, id: &str) -> Result<()> {
        let n = self.conn().execute(
            "DELETE FROM passkeys WHERE person = ?1 AND id = ?2",
            params![person, id],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("{person}/passkeys/{id} not found")));
        }
        Ok(())
    }
}

impl Store {
    /// The people who let an app see their personal records.
    pub fn app_grants(&self, app_id: &str) -> Result<Vec<String>> {
        grants_for(&self.conn(), app_id)
    }

    /// The apps an account (`users/{id}` or `superusers/{id}`) has let see personal records.
    pub fn person_app_grants(&self, account: &str) -> Result<Vec<Value>> {
        validate_account_path(account)?;
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT app_id, create_time FROM app_grants WHERE person = ?1 ORDER BY app_id",
        )?;
        let rows = stmt.query_map(params![account], |r| {
            let (app, time): (String, String) = (r.get(0)?, r.get(1)?);
            Ok(serde_json::json!({
                "path": format!("{account}/app-grants/{app}"),
                "app": format!("apps/{app}"),
                "create_time": time,
            }))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Lets an app see an account's personal records.
    pub fn grant_app(&self, account: &str, app_id: &str) -> Result<Value> {
        validate_account_path(account)?;
        self.app(app_id)?;
        let conn = self.conn();
        if resolve_acting_user_conn(&conn, account)?.is_none() {
            return Err(Error::NotFound(format!("{account} not found")));
        }
        conn.execute(
            "INSERT OR IGNORE INTO app_grants (app_id, person, create_time) VALUES (?1, ?2, ?3)",
            params![app_id, account, timefmt::now()],
        )?;
        drop(conn);
        self.person_app_grants(account)?
            .into_iter()
            .find(|g| g["app"] == format!("apps/{app_id}"))
            .ok_or_else(|| Error::Internal("grant vanished".into()))
    }

    pub fn revoke_app_grant(&self, account: &str, app_id: &str) -> Result<()> {
        validate_account_path(account)?;
        let n = self.conn().execute(
            "DELETE FROM app_grants WHERE app_id = ?1 AND person = ?2",
            params![app_id, account],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!(
                "{account}/app-grants/{app_id} not found"
            )));
        }
        Ok(())
    }

    // Front-door mTLS client certificates

    /// Records a newly issued front-door mTLS client certificate.
    #[allow(clippy::too_many_arguments)]
    pub fn create_client_cert(
        &self,
        person: &str,
        app_id: Option<&str>,
        connection_id: Option<&str>,
        label: &str,
        kind: &str,
        fingerprint: &str,
        expire_time: &str,
    ) -> Result<ClientCert> {
        let id = format!("cc_{}", ids::random(12));
        let now = timefmt::now();
        let label = label.trim();
        let label = if label.is_empty() { "Device" } else { label };
        let fp = fingerprint.trim().to_ascii_lowercase();
        self.conn().execute(
            "INSERT INTO client_certs
                (id, person, app_id, connection_id, label, kind, fingerprint, create_time, expire_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![id, person, app_id, connection_id, label, kind, fp, now, expire_time],
        )?;
        self.get_client_cert(&id)
    }

    pub fn get_client_cert(&self, id: &str) -> Result<ClientCert> {
        self.conn()
            .query_row(
                "SELECT id, person, app_id, connection_id, label, kind, fingerprint,
                        create_time, expire_time, last_used_time, revoke_time
                 FROM client_certs WHERE id = ?1",
                params![id],
                row_to_client_cert,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("client-certs/{id} not found")))
    }

    /// Lists client certificates, newest first. When `person_filter` is `Some`,
    /// returns only certs owned by that person (`people/{id}`).
    pub fn list_client_certs(&self, person_filter: Option<&str>) -> Result<Vec<ClientCert>> {
        let conn = self.conn();
        let mut out = Vec::new();
        if let Some(person) = person_filter {
            let mut stmt = conn.prepare(
                "SELECT id, person, app_id, connection_id, label, kind, fingerprint,
                        create_time, expire_time, last_used_time, revoke_time
                 FROM client_certs WHERE person = ?1 ORDER BY create_time DESC",
            )?;
            let rows = stmt.query_map(params![person], row_to_client_cert)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, person, app_id, connection_id, label, kind, fingerprint,
                        create_time, expire_time, last_used_time, revoke_time
                 FROM client_certs ORDER BY create_time DESC",
            )?;
            let rows = stmt.query_map([], row_to_client_cert)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    /// Looks up a currently active (non-revoked, non-expired) client cert by its
    /// lowercase SHA-256 leaf DER fingerprint.
    pub fn find_active_client_cert_by_fingerprint(&self, fingerprint: &str) -> Result<Option<ClientCert>> {
        let fp = fingerprint.trim().to_ascii_lowercase();
        let now = timefmt::now();
        let cert = self
            .conn()
            .query_row(
                "SELECT id, person, app_id, connection_id, label, kind, fingerprint,
                        create_time, expire_time, last_used_time, revoke_time
                 FROM client_certs
                 WHERE fingerprint = ?1 AND revoke_time IS NULL AND expire_time > ?2",
                params![fp, now],
                row_to_client_cert,
            )
            .optional()?;
        Ok(cert)
    }

    /// Counts currently active (non-revoked, non-expired) client certificates.
    pub fn active_client_cert_count(&self) -> Result<usize> {
        let now = timefmt::now();
        let n: i64 = self.conn().query_row(
            "SELECT COUNT(*) FROM client_certs WHERE revoke_time IS NULL AND expire_time > ?1",
            params![now],
            |r| r.get(0),
        )?;
        Ok(n.max(0) as usize)
    }

    /// Revokes a single client certificate immediately.
    pub fn revoke_client_cert(&self, id: &str) -> Result<ClientCert> {
        let cert = self.get_client_cert(id)?;
        if cert.revoke_time.is_none() {
            let now = timefmt::now();
            self.conn().execute(
                "UPDATE client_certs SET revoke_time = ?2 WHERE id = ?1 AND revoke_time IS NULL",
                params![id, now],
            )?;
        }
        self.get_client_cert(id)
    }

    /// Records the last time a client certificate was used over the front door.
    pub fn touch_client_cert(&self, fingerprint: &str) -> Result<()> {
        let fp = fingerprint.trim().to_ascii_lowercase();
        let now = timefmt::now();
        self.conn().execute(
            "UPDATE client_certs SET last_used_time = ?2 WHERE fingerprint = ?1 AND revoke_time IS NULL",
            params![fp, now],
        )?;
        Ok(())
    }

    /// Returns the OAuth `connection` id associated with an active bearer token, if any.
    pub fn token_connection_id(&self, raw_token: &str) -> Result<Option<String>> {
        let hash = hash_secret(raw_token);
        let id: Option<Option<String>> = self
            .conn()
            .query_row(
                "SELECT connection FROM tokens WHERE hash = ?1 AND revoke_time IS NULL",
                params![hash],
                |r| r.get(0),
            )
            .optional()?;
        Ok(id.flatten())
    }
}

/// A front-door mTLS client certificate issued by this Homestead's Client-Auth CA.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ClientCert {
    pub id: String,
    pub person: String,
    pub app_id: Option<String>,
    pub connection_id: Option<String>,
    pub label: String,
    pub kind: String,
    pub fingerprint: String,
    pub create_time: String,
    pub expire_time: String,
    pub last_used_time: Option<String>,
    pub revoke_time: Option<String>,
}

impl ClientCert {
    pub fn is_active(&self) -> bool {
        self.revoke_time.is_none() && self.expire_time > timefmt::now()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "path": format!("homestead/front-door/client-certs/{}", self.id),
            "person": self.person,
            "app_id": self.app_id,
            "connection_id": self.connection_id,
            "label": self.label,
            "kind": self.kind,
            "fingerprint": self.fingerprint,
            "create_time": self.create_time,
            "expire_time": self.expire_time,
            "last_used_time": self.last_used_time,
            "revoke_time": self.revoke_time,
            "active": self.is_active(),
        })
    }
}

fn row_to_client_cert(r: &rusqlite::Row<'_>) -> rusqlite::Result<ClientCert> {
    Ok(ClientCert {
        id: r.get(0)?,
        person: r.get(1)?,
        app_id: r.get(2)?,
        connection_id: r.get(3)?,
        label: r.get(4)?,
        kind: r.get(5)?,
        fingerprint: r.get(6)?,
        create_time: r.get(7)?,
        expire_time: r.get(8)?,
        last_used_time: r.get(9)?,
        revoke_time: r.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_up() -> (Store, IssuedToken) {
        let store = Store::open_in_memory().unwrap();
        let (su, token) = store
            .bootstrap_superuser("alex@example.com", "strong-password-123", Some("Alex"))
            .unwrap();
        assert!(su.path.starts_with("superusers/"));
        (store, token)
    }

    #[test]
    fn bootstrap_runs_once_and_signs_in_the_superuser() {
        let (store, token) = set_up();
        assert!(token.token.starts_with("hsx_"));
        let who = store.authenticate(&token.token).unwrap();
        assert!(who.is_superuser());
        assert!(store
            .bootstrap_superuser("again@example.com", "strong-password-123", Some("Sam"))
            .is_err());
    }

    #[test]
    fn bad_and_revoked_tokens_fail() {
        let (store, token) = set_up();
        assert!(matches!(
            store.authenticate("hss_nope"),
            Err(Error::Unauthenticated(_))
        ));
        store.revoke_token(&token.token).unwrap();
        assert!(store.authenticate(&token.token).is_err());
    }

    #[test]
    fn apps_get_scoped_tokens() {
        let (store, token) = set_up();
        assert!(store
            .create_app(Some("finance"), "Finance", vec!["receipts:destroy".into()])
            .is_err());
        store
            .create_app(
                Some("finance"),
                "Finance",
                vec!["receipts:read".into(), "transactions:write".into()],
            )
            .unwrap();
        let app_token = store.issue_app_token("finance").unwrap();
        let app = store.authenticate(&app_token.token).unwrap();
        assert!(app.can(Access::Read, "receipts"));
        assert!(!app.can(Access::Write, "receipts"));
        assert!(app.can(Access::Write, "transactions"));
        assert!(!app.can(Access::Read, "photos"));
        assert!(!app.can_see_owner(&token.principal));

        store.delete_app("finance").unwrap();
        assert!(store.authenticate(&app_token.token).is_err());
    }

    #[test]
    fn user_sessions_and_revoke_all_access() {
        let (store, admin_tok) = set_up();
        store
            .create(
                "users",
                Some("june"),
                json!({"display_name": "June"}),
                &admin_tok.principal,
            )
            .unwrap();
        let s1 = store.start_session("users/june", Some("Laptop")).unwrap();
        let s2 = store.start_session("users/june", Some("Phone")).unwrap();
        assert_eq!(store.devices("users/june").unwrap().len(), 2);

        store.revoke_all_access("users/june").unwrap();
        assert!(store.authenticate(&s1.token).is_err());
        assert!(store.authenticate(&s2.token).is_err());
        assert!(store.devices("users/june").unwrap().is_empty());
    }

    #[test]
    fn users_see_their_own_records_and_cannot_write_users_collection() {
        let user = Principal::User {
            id: "maya".into(),
            email: None,
        };
        assert!(user
            .check(Access::Write, "receipts", Some("users/maya"))
            .is_ok());
        assert!(user
            .check(Access::Read, "receipts", Some("users/other"))
            .is_err());
        assert!(user.check(Access::Write, "users", None).is_err());
        assert!(user
            .check(Access::Read, "users", Some("users/maya"))
            .is_ok());
    }

    #[test]
    fn deleting_a_user_signs_them_out() {
        let (store, admin_tok) = set_up();
        store
            .create(
                "users",
                Some("sam"),
                json!({"display_name": "Sam"}),
                &admin_tok.principal,
            )
            .unwrap();
        let t = store.start_session("users/sam", Some("Laptop")).unwrap();
        store.authenticate(&t.token).unwrap();
        store
            .delete("users", "sam", None, &admin_tok.principal)
            .unwrap();
        assert!(store.authenticate(&t.token).is_err());
    }

    #[test]
    fn auth_events_are_logged_newest_first() {
        let (store, admin_tok) = set_up();
        store
            .log_auth(&admin_tok.principal, "app.create", "apps/finance")
            .unwrap();
        store
            .log_auth(&admin_tok.principal, "user.create", "users/june")
            .unwrap();
        let all = store.auth_events(None, 10).unwrap();
        assert_eq!(all[0].action, "user.create");
        assert_eq!(store.auth_events(Some("users/june"), 10).unwrap().len(), 1);
    }

    #[test]
    fn passkeys_store_and_update() {
        let (store, admin_tok) = set_up();
        let p = &admin_tok.principal;
        let h1 = store.passkey_handle(p).unwrap();
        assert_eq!(h1, store.passkey_handle(p).unwrap());
        let pk = store.add_passkey(p, "MacBook", "{}").unwrap();
        store.touch_passkey(p, &pk.id, "{\"n\":1}").unwrap();
        assert_eq!(store.passkeys(p).unwrap()[0].data, "{\"n\":1}");
        store.delete_passkey(p, &pk.id).unwrap();
        assert!(store.passkeys(p).unwrap().is_empty());
    }

    #[test]
    fn service_scopes_cannot_use_extend_level() {
        for &service in SERVICE_SCOPES {
            assert!(
                validate_scopes(&[format!("{service}:read")]).is_ok(),
                "{service}:read should be valid"
            );
            assert!(
                validate_scopes(&[format!("{service}:write")]).is_ok(),
                "{service}:write should be valid"
            );
            assert!(
                matches!(
                    validate_scopes(&[format!("{service}:extend")]),
                    Err(Error::InvalidArgument(_))
                ),
                "{service}:extend must be rejected"
            );
        }
        assert!(matches!(
            validate_scopes(&["schema:extend".into()]),
            Err(Error::InvalidArgument(_))
        ));
    }

    #[test]
    fn personalization_validation_and_tamper_fallback() {
        assert_eq!(validate_emblem("🌲").unwrap(), "🌲");
        assert_eq!(validate_emblem("  ☀️  ").unwrap(), "☀️");
        assert!(validate_emblem("").is_err());
        assert!(validate_emblem("<svg onload=alert(1)>").is_err());
        assert!(validate_emblem("🏡🏡").is_err());

        assert_eq!(validate_accent_color("#2f6f4e").unwrap(), "#2f6f4e");
        assert_eq!(validate_accent_color(" #2F6F4E ").unwrap(), "#2f6f4e");
        assert_eq!(validate_accent_color("#B85437").unwrap(), "#b85437");
        assert!(validate_accent_color("#ff00ff").is_err());
        assert!(validate_accent_color("red").is_err());
        assert!(validate_accent_color("\"><script>alert(1)</script>").is_err());

        let (store, _) = set_up();
        assert_eq!(store.homestead_emblem().unwrap(), DEFAULT_EMBLEM);
        assert_eq!(
            store.homestead_accent_color().unwrap(),
            DEFAULT_ACCENT_COLOR
        );

        store.put_setting("homestead_emblem", "🦉").unwrap();
        store
            .put_setting("homestead_accent_color", "#25638f")
            .unwrap();
        assert_eq!(store.homestead_emblem().unwrap(), "🦉");
        assert_eq!(store.homestead_accent_color().unwrap(), "#25638f");

        // Direct DB tamper falls back cleanly to curated defaults.
        store
            .put_setting("homestead_emblem", "<img src=x>")
            .unwrap();
        store
            .put_setting("homestead_accent_color", "\"><script>")
            .unwrap();
        assert_eq!(store.homestead_emblem().unwrap(), DEFAULT_EMBLEM);
        assert_eq!(
            store.homestead_accent_color().unwrap(),
            DEFAULT_ACCENT_COLOR
        );
    }
}

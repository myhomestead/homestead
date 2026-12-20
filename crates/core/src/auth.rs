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
/// A guest's device stays signed in for 90 days past its last use.
pub const DEVICE_SECONDS: i64 = 90 * 24 * 3600;
/// The session handed out by setup is short: enough to add a passkey.
pub const SETUP_SESSION_SECONDS: i64 = 3600;
/// An invite can be claimed for 24 hours after it's made.
pub const INVITE_CLAIM_SECONDS: i64 = 24 * 3600;
pub const DEFAULT_INVITE_DEVICES: i64 = 3;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Admin,
    Member,
    Guest,
}

impl Role {
    fn parse(s: &str) -> Option<Role> {
        match s {
            "admin" => Some(Role::Admin),
            "member" => Some(Role::Member),
            "guest" => Some(Role::Guest),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    /// Change only the caller's own `ext` fields on an existing record.
    Extend,
    Write,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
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
    /// Homestead household person (`people/{id}`).
    Person {
        id: String,
        role: Role,
    },
    App {
        id: String,
        scopes: Vec<String>,
        /// The `ext` namespaces it may write.
        extensions: Vec<String>,
        /// Set when an app's page acts for a signed-in person: never more
        /// than that person could do, nor more than the app was granted.
        person: Option<(String, Role)>,
        /// People who let this app see their personal records too.
        granted: Vec<String>,
        /// Optional CEL constraint attached to an attenuated or constrained token.
        cel_constraint: Option<String>,
    },
    /// A guest viewing one shared page. Can only use that share.
    Share {
        share: String,
        person: String,
    },
}

impl Principal {
    /// The resource path recorded as the actor in the change log.
    pub fn path(&self) -> String {
        match self {
            Principal::Superuser { id, .. } => format!("superusers/{id}"),
            Principal::User { id, .. } => format!("users/{id}"),
            Principal::Person { id, .. } => format!("people/{id}"),
            Principal::App { id, .. } => format!("apps/{id}"),
            Principal::Share { person, .. } => format!("people/{person}"),
        }
    }

    /// The acting human user/person path (`users/{id}` or `people/{id}`), even when
    /// calling through an app or share.
    pub fn acting_person(&self) -> Option<String> {
        match self {
            Principal::Superuser { id, .. } => Some(format!("superusers/{id}")),
            Principal::User { id, .. } => Some(format!("users/{id}")),
            Principal::Person { id, .. } => Some(format!("people/{id}")),
            Principal::App {
                person: Some((p, _)),
                ..
            } => Some(format!("people/{p}")),
            Principal::Share { person, .. } => Some(format!("people/{person}")),
            Principal::App { person: None, .. } => None,
        }
    }

    /// The acting person's role, when calling as a person or via an app acting for a person.
    pub fn acting_role(&self) -> Option<Role> {
        match self {
            Principal::Superuser { .. } => Some(Role::Admin),
            Principal::User { .. } => Some(Role::Member),
            Principal::Person { role, .. } => Some(*role),
            Principal::App {
                person: Some((_, role)),
                ..
            } => Some(*role),
            _ => None,
        }
    }

    pub fn is_superuser(&self) -> bool {
        matches!(self, Principal::Superuser { .. })
    }

    pub fn is_admin(&self) -> bool {
        matches!(
            self,
            Principal::Superuser { .. }
                | Principal::Person {
                    role: Role::Admin,
                    ..
                }
        )
    }

    /// Whether this caller may read or write a collection at all.
    pub fn can(&self, access: Access, collection: &str) -> bool {
        match self {
            Principal::Superuser { .. } => true,
            Principal::User { .. } => collection != "people" || access == Access::Read,
            Principal::Person {
                role: Role::Admin, ..
            } => true,
            Principal::Person {
                role: Role::Member, ..
            } => collection != "people" || access == Access::Read,
            Principal::Person {
                role: Role::Guest, ..
            } => false,
            Principal::App { scopes, person, .. } => {
                let person_ok = match person {
                    Some((_, Role::Member)) => collection != "people" || access == Access::Read,
                    Some((_, Role::Guest)) => false,
                    _ => true,
                };
                person_ok && scopes.iter().any(|s| scope_allows(s, access, collection))
            }
            Principal::Share { .. } => false,
        }
    }

    /// Owners whose records this caller can see; `None` means all.
    pub fn visible_owners(&self) -> Option<Vec<String>> {
        match self {
            Principal::Superuser { .. } => None,
            Principal::User { id, .. } => Some(vec![
                format!("users/{id}"),
                "household".into(),
                "groups/household".into(),
            ]),
            Principal::Person {
                role: Role::Admin, ..
            } => None,
            Principal::Person {
                role: Role::Member,
                id,
            } => Some(vec![
                "household".into(),
                "groups/household".into(),
                format!("people/{id}"),
            ]),
            Principal::Person {
                role: Role::Guest, ..
            } => Some(Vec::new()),
            Principal::App {
                id,
                person: None,
                granted,
                ..
            } => Some(
                ["household".to_string(), "groups/household".to_string(), format!("apps/{id}")]
                    .into_iter()
                    .chain(granted.iter().map(|g| format!("people/{g}")))
                    .collect(),
            ),
            Principal::App {
                person: Some((p, Role::Admin)),
                ..
            } => Some(vec![
                "household".into(),
                "groups/household".into(),
                format!("people/{p}"),
            ]),
            Principal::App {
                person: Some((p, Role::Member)),
                ..
            } => Some(vec![
                "household".into(),
                "groups/household".into(),
                format!("people/{p}"),
            ]),
            Principal::App {
                person: Some((_, Role::Guest)),
                ..
            } => Some(Vec::new()),
            Principal::Share { .. } => Some(Vec::new()),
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
            Principal::Superuser { .. }
            | Principal::Person {
                role: Role::Admin, ..
            } => true,
            Principal::App { scopes, person, .. } => {
                !matches!(person, Some((_, Role::Guest))) && scopes.iter().any(|s| s == scope)
            }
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

/// Scopes that aren't record collections. `blobs` covers files; the rest
/// are for builder agents: `sandboxes` (make throwaway Homesteads) and
/// `schema` (read the types and installed apps).
pub const SERVICE_SCOPES: &[&str] = &["blobs", "sandboxes", "schema"];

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
            if coll == "invites" {
                return level == "create_guest";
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
            let record = coll == "*" || schema::is_valid_collection_ref(coll);
            (record || SERVICE_SCOPES.contains(&coll))
                && (matches!(level, "read" | "write")
                    || (matches!(level, "propose" | "extend" | "share") && record))
        });
        if !ok {
            return Err(Error::invalid(format!(
                "scope \"{scope}\" must look like receipts:read, receipts:propose, receipts:extend, receipts:write, schema:propose, albums:share, grants:manage, groups:read, invites:create_guest, blobs:read_referenced, ai:use, ai:vision, or *:read"
            )));
        }
    }
    Ok(())
}

pub fn hash_secret(secret: &str) -> String {
    Sha256::digest(secret.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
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

#[derive(Debug, Clone, Serialize)]
pub struct Invite {
    pub path: String,
    pub id: String,
    pub person: String,
    pub max_devices: i64,
    pub claimed_devices: i64,
    pub claim_end_time: String,
    pub create_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoke_time: Option<String>,
}

/// A signed-in browser or phone: a session or a claimed guest device.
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

/// An active browser session or claimed device returned by onboarding status polling.
#[derive(Debug, Clone, Serialize)]
pub struct OnboardingSession {
    pub id: String,
    pub kind: String,
    pub principal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invite: Option<String>,
    pub create_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_time: Option<String>,
}

/// Invite status including live claim tracking for the setup wizard.
#[derive(Debug, Clone, Serialize)]
pub struct OnboardingInvite {
    pub path: String,
    pub id: String,
    pub person: String,
    pub max_devices: i64,
    pub claimed_devices: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim_time: Option<String>,
    pub claim_end_time: String,
    pub create_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoke_time: Option<String>,
}

/// Snapshot of active sessions and invite claim state for real-time onboarding feedback.
#[derive(Debug, Clone, Serialize)]
pub struct OnboardingEvents {
    pub session_count: u64,
    pub recent_sessions: Vec<OnboardingSession>,
    pub invites: Vec<OnboardingInvite>,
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
        // Explicit capability scopes (ai:*, grants:*, groups:*, invites:*) never match wildcards.
        if matches!(c_coll, "ai" | "grants" | "groups" | "invites") {
            return p_coll == c_coll
                && (p_level == c_level || (c_coll == "groups" && p_level == "write" && c_level == "read"));
        }
        if c_coll == "blobs" || c_coll == "schema" || c_coll == "sandboxes" {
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

fn person_id(path: &str) -> Result<&str> {
    path.strip_prefix("people/")
        .filter(|id| ids::validate(id).is_ok())
        .ok_or_else(|| Error::invalid(format!("\"{path}\" is not a person path like people/june")))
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

pub(crate) fn person_role(conn: &Connection, id: &str) -> Result<Option<Role>> {
    let row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT data, delete_time FROM records WHERE collection = 'people' AND id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        Some((data, None)) => serde_json::from_str::<Value>(&data)
            .ok()
            .and_then(|v| v.get("role").and_then(Value::as_str).and_then(Role::parse)),
        _ => None,
    })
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

    fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<()> {
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn needs_setup(&self) -> Result<bool> {
        Ok(self.setting("setup_time")?.is_none())
    }

    /// First run: names the Homestead, creates the first admin and returns a
    /// short session so they can add a passkey. Works once.
    pub fn complete_setup(
        &self,
        homestead_name: &str,
        admin_id: &str,
        display_name: &str,
    ) -> Result<IssuedToken> {
        if !self.needs_setup()? {
            return Err(Error::FailedPrecondition(
                "this Homestead is already set up".into(),
            ));
        }
        if homestead_name.trim().is_empty() {
            return Err(Error::invalid("the Homestead needs a name"));
        }
        self.create(
            "people",
            Some(admin_id),
            json!({"display_name": display_name, "role": "admin"}),
            "setup",
        )?;
        let conn = self.conn();
        Self::set_setting(&conn, "homestead_name", homestead_name.trim())?;
        Self::set_setting(&conn, "setup_time", &timefmt::now())?;
        issue(
            &conn,
            "session",
            &format!("people/{admin_id}"),
            Some(SETUP_SESSION_SECONDS),
            None,
            None,
        )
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
                    person: None,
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
                    person: None,
                    granted: Vec::new(),
                    cel_constraint,
                }
            } else {
                Principal::User {
                    id: user_id.to_string(),
                    email,
                }
            }
        } else if let Some(person) = principal.strip_prefix("people/") {
            let role = person_role(&conn, person)?.ok_or_else(unauthenticated)?;
            if parsed_override.is_some() || cel_constraint.is_some() || kind == "hook_invocation" {
                let effective_scopes = parsed_override.unwrap_or_else(|| match role {
                    Role::Admin => vec!["*:write".into(), "blobs:write".into(), "schema:write".into()],
                    Role::Member => vec!["*:write".into(), "blobs:write".into(), "schema:read".into()],
                    Role::Guest => Vec::new(),
                });
                Principal::App {
                    id: format!("token-{id}"),
                    scopes: effective_scopes,
                    extensions: Vec::new(),
                    person: Some((person.to_string(), role)),
                    granted: Vec::new(),
                    cel_constraint,
                }
            } else {
                Principal::Person {
                    id: person.to_string(),
                    role,
                }
            }
        } else if principal.starts_with("hooks/") || principal.starts_with("actions/") {
            let effective_scopes = parsed_override.unwrap_or_default();
            Principal::App {
                id: format!("hook-{id}"),
                scopes: effective_scopes,
                extensions: Vec::new(),
                person: None,
                granted: Vec::new(),
                cel_constraint,
            }
        } else if let Some(app) = principal.strip_prefix("apps/") {
            let (app, person) = match app.split_once('@') {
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
            let person = match person {
                Some(p) => {
                    let role = person_role(&conn, &p)?.ok_or_else(unauthenticated)?;
                    Some((p, role))
                }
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
                person,
                granted: grants_for(&conn, app)?,
                cel_constraint,
            }
        } else if let Some(rest) = principal.strip_prefix("shares/") {
            let (share, person) = rest.split_once('@').ok_or_else(unauthenticated)?;
            person_role(&conn, person)?.ok_or_else(unauthenticated)?;
            Principal::Share {
                share: share.to_string(),
                person: person.to_string(),
            }
        } else {
            return Err(unauthenticated());
        };

        let slide = match kind.as_str() {
            "device" => Some(DEVICE_SECONDS),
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

    /// How long an app page's token lasts.
    pub const PAGE_SECONDS: i64 = 12 * 3600;
    /// How long a guest's token for one shared page lasts.
    pub const SHARE_SECONDS: i64 = 2 * 3600;

    /// A token for an app's page, acting for a signed-in household member.
    pub fn issue_page_token(&self, app_id: &str, person: &str) -> Result<IssuedToken> {
        let pid = person_id(person)?;
        let conn = self.conn();
        match person_role(&conn, pid)? {
            Some(Role::Admin | Role::Member) => {}
            _ => {
                return Err(Error::PermissionDenied(
                    "only household members use app pages".into(),
                ))
            }
        }
        issue(
            &conn,
            "page",
            &format!("apps/{app_id}@{pid}"),
            Some(Self::PAGE_SECONDS),
            None,
            None,
        )
    }

    /// A token for a guest to view one shared page.
    pub fn issue_share_token(&self, share_id: &str, person: &str) -> Result<IssuedToken> {
        let pid = person_id(person)?;
        issue(
            &self.conn(),
            "share",
            &format!("shares/{share_id}@{pid}"),
            Some(Self::SHARE_SECONDS),
            None,
            None,
        )
    }

    /// Starts a full session for a person, after a passkey sign-in.
    pub fn start_session(&self, person: &str, device_name: Option<&str>) -> Result<IssuedToken> {
        let conn = self.conn();
        person_role(&conn, person_id(person)?)?
            .ok_or_else(|| Error::NotFound(format!("{person} not found")))?;
        issue(
            &conn,
            "session",
            person,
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
        if matches!(who, Principal::Share { .. }) {
            return Err(Error::PermissionDenied(
                "shared page tokens cannot be attenuated".into(),
            ));
        }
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
            (Principal::Person { role, .. }, Some(req)) => {
                validate_scopes(&req)?;
                let ceiling: Vec<String> = match role {
                    Role::Admin => vec![
                        "*:write".into(),
                        "blobs:write".into(),
                        "schema:write".into(),
                        "grants:manage".into(),
                        "groups:write".into(),
                        "invites:create_guest".into(),
                        "ai:use".into(),
                        "ai:vision".into(),
                    ],
                    Role::Member => vec!["*:write".into(), "blobs:write".into(), "schema:read".into(), "groups:read".into()],
                    Role::Guest => Vec::new(),
                };
                for s in &req {
                    if matches!(role, Role::Member) && s == "people:write" {
                        return Err(Error::PermissionDenied(
                            "members cannot attenuate a token with people:write".into(),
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
            (Principal::Person { role, .. }, None) => {
                let default_scopes = match role {
                    Role::Admin => vec!["*:write".into(), "blobs:write".into(), "schema:write".into()],
                    Role::Member => vec!["*:write".into(), "blobs:write".into(), "schema:read".into()],
                    Role::Guest => Vec::new(),
                };
                Some(default_scopes)
            }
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
            (Principal::Share { .. }, _) => unreachable!(),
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

    /// Removes an app, cleans up any manifest-provisioned hooks/actions, and revokes all its tokens.
    pub fn delete_app(&self, id: &str) -> Result<()> {
        self.app(id)?;
        if let Some(m) = self.manifest(id).ok().flatten() {
            for h in &m.hooks {
                let _ = self.delete_hook(&format!("{id}-{}", h.id));
            }
            for a in &m.actions {
                let _ = self.delete_action(&format!("{id}-{}", a.id));
            }
        }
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

    // Invites

    /// Makes an invite link secret for a person. The secret is shown once.
    pub fn create_invite(
        &self,
        person: &str,
        max_devices: Option<i64>,
    ) -> Result<(Invite, String)> {
        let pid = person_id(person)?;
        let max_devices = max_devices.unwrap_or(DEFAULT_INVITE_DEVICES);
        if !(1..=10).contains(&max_devices) {
            return Err(Error::invalid("max_devices must be between 1 and 10"));
        }
        let conn = self.conn();
        person_role(&conn, pid)?.ok_or_else(|| Error::NotFound(format!("{person} not found")))?;
        let id = ids::generate("iv");
        let secret = ids::random(32);
        let now = timefmt::now();
        let claim_end_time = timefmt::after(INVITE_CLAIM_SECONDS);
        conn.execute(
            "INSERT INTO invites (id, person, secret_hash, max_devices, claim_end_time, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, person, hash_secret(&secret), max_devices, claim_end_time, now],
        )?;
        let invite = Invite {
            path: format!("invites/{id}"),
            id,
            person: person.to_string(),
            max_devices,
            claimed_devices: 0,
            claim_end_time,
            create_time: now,
            revoke_time: None,
        };
        Ok((invite, secret))
    }

    pub fn invites(&self) -> Result<Vec<Invite>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, person, max_devices, claimed, claim_end_time, create_time, revoke_time
             FROM invites ORDER BY create_time DESC, id",
        )?;
        let rows = stmt.query_map([], |r| {
            let id: String = r.get(0)?;
            Ok(Invite {
                path: format!("invites/{id}"),
                id,
                person: r.get(1)?,
                max_devices: r.get(2)?,
                claimed_devices: r.get(3)?,
                claim_end_time: r.get(4)?,
                create_time: r.get(5)?,
                revoke_time: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Makes an invite open a share once its device is claimed.
    pub fn set_invite_share(&self, id: &str, share: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE invites SET share = ?2 WHERE id = ?1",
            params![id, share],
        )?;
        Ok(())
    }

    /// The share an invite opens, if any.
    pub fn invite_share(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT share FROM invites WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .flatten())
    }

    pub fn revoke_invite(&self, id: &str) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE invites SET revoke_time = ?2 WHERE id = ?1 AND revoke_time IS NULL",
            params![id, timefmt::now()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!(
                "invites/{id} not found or already revoked"
            )));
        }
        Ok(())
    }

    /// A guest's device opens an invite link and taps the button: it gets a
    /// long-lived device token. Each invite works on a few devices, for a day.
    pub fn claim_invite(
        &self,
        id: &str,
        secret: &str,
        device_name: Option<&str>,
    ) -> Result<IssuedToken> {
        let ask = || {
            Error::FailedPrecondition(
                "this link no longer works; ask your family for a new one".into(),
            )
        };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let row: Option<(String, String, i64, i64, String, Option<String>)> = tx
            .query_row(
                "SELECT person, secret_hash, max_devices, claimed, claim_end_time, revoke_time
                 FROM invites WHERE id = ?1",
                params![id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?;
        let (person, secret_hash, max_devices, claimed, claim_end, revoked) =
            row.ok_or_else(ask)?;
        if !constant_time_eq(&secret_hash, &hash_secret(secret)) {
            return Err(ask());
        }
        if revoked.is_some() || claim_end <= timefmt::now() || claimed >= max_devices {
            return Err(ask());
        }
        person_role(&tx, person_id(&person)?)?.ok_or_else(ask)?;
        tx.execute(
            "UPDATE invites SET claimed = claimed + 1 WHERE id = ?1",
            params![id],
        )?;
        let token = issue(
            &tx,
            "device",
            &person,
            Some(DEVICE_SECONDS),
            device_name,
            Some(id),
        )?;
        tx.commit()?;
        Ok(token)
    }

    // Devices

    /// Signed-in sessions and claimed devices for a person.
    pub fn devices(&self, person: &str) -> Result<Vec<Device>> {
        person_id(person)?;
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, kind, device_name, create_time, last_used_time, expire_time FROM tokens
             WHERE principal = ?1 AND kind IN ('session', 'device') AND revoke_time IS NULL
               AND (expire_time IS NULL OR expire_time > ?2)
             ORDER BY create_time DESC",
        )?;
        let rows = stmt.query_map(params![person, timefmt::now()], |r| {
            let id: String = r.get(0)?;
            Ok(Device {
                path: format!("{person}/devices/{id}"),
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

    pub fn remove_device(&self, person: &str, id: &str) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE tokens SET revoke_time = ?3
             WHERE principal = ?1 AND id = ?2 AND kind IN ('session', 'device') AND revoke_time IS NULL",
            params![person, id, timefmt::now()],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("{person}/devices/{id} not found")));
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

    /// Snapshot of active sessions/devices and invites (with latest claim timestamp)
    /// for the admin setup wizard's real-time connection celebration.
    pub fn onboarding_events(&self) -> Result<OnboardingEvents> {
        let conn = self.conn();
        let now = timefmt::now();
        let mut sess_stmt = conn.prepare(
            "SELECT id, kind, principal, device_name, invite, create_time, last_used_time
             FROM tokens
             WHERE kind IN ('session', 'device')
               AND revoke_time IS NULL
               AND (expire_time IS NULL OR expire_time > ?1)
             ORDER BY create_time DESC, id DESC",
        )?;
        let recent_sessions: Vec<OnboardingSession> = sess_stmt
            .query_map(params![now], |r| {
                Ok(OnboardingSession {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    principal: r.get(2)?,
                    display_name: r.get(3)?,
                    invite: r.get(4)?,
                    create_time: r.get(5)?,
                    last_used_time: r.get(6)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;

        let mut inv_stmt = conn.prepare(
            "SELECT i.id, i.person, i.max_devices, i.claimed, i.claim_end_time, i.create_time, i.revoke_time,
                    (SELECT MAX(t.create_time) FROM tokens t WHERE t.invite = i.id) AS claim_time
             FROM invites i
             ORDER BY i.create_time DESC, i.id",
        )?;
        let invites: Vec<OnboardingInvite> = inv_stmt
            .query_map([], |r| {
                let id: String = r.get(0)?;
                let person: String = r.get(1)?;
                let claimed_devices: i64 = r.get(3)?;
                Ok(OnboardingInvite {
                    path: format!("invites/{id}"),
                    id,
                    claimed_by: if claimed_devices > 0 {
                        Some(person.clone())
                    } else {
                        None
                    },
                    person,
                    max_devices: r.get(2)?,
                    claimed_devices,
                    claim_end_time: r.get(4)?,
                    create_time: r.get(5)?,
                    revoke_time: r.get(6)?,
                    claim_time: r.get(7)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;

        Ok(OnboardingEvents {
            session_count: recent_sessions.len() as u64,
            recent_sessions,
            invites,
        })
    }

    /// The "Revoke all access" button: every session, device and open invite.
    pub fn revoke_all_access(&self, person: &str) -> Result<()> {
        person_id(person)?;
        let conn = self.conn();
        let now = timefmt::now();
        conn.execute(
            "UPDATE tokens SET revoke_time = ?2 WHERE principal = ?1 AND revoke_time IS NULL",
            params![person, now],
        )?;
        conn.execute(
            "UPDATE invites SET revoke_time = ?2 WHERE person = ?1 AND revoke_time IS NULL",
            params![person, now],
        )?;
        // App pages and connected apps acting for them stop too.
        conn.execute(
            "UPDATE tokens SET revoke_time = ?2 WHERE principal LIKE 'apps/%@' || ?1 AND revoke_time IS NULL",
            params![person.trim_start_matches("people/"), now],
        )?;
        conn.execute(
            "UPDATE agent_connections SET revoke_time = ?2, refresh_hash = NULL, previous_hash = NULL
             WHERE person = ?1 AND revoke_time IS NULL",
            params![person, now],
        )?;
        conn.execute(
            "UPDATE client_certs SET revoke_time = ?2 WHERE person = ?1 AND revoke_time IS NULL",
            params![person, now],
        )?;
        Ok(())
    }

    // Passkeys

    /// A stable random handle for the person, which passkeys are bound to.
    pub fn passkey_handle(&self, person: &str) -> Result<String> {
        person_id(person)?;
        let conn = self.conn();
        let existing: Option<String> = conn
            .query_row(
                "SELECT handle FROM passkey_users WHERE person = ?1",
                params![person],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(h) = existing {
            return Ok(h);
        }
        let handle = ids::random(32);
        conn.execute(
            "INSERT INTO passkey_users (person, handle) VALUES (?1, ?2)",
            params![person, handle],
        )?;
        Ok(handle)
    }

    /// All `(person, handle)` pairs with registered passkey handles, for
    /// resolving discoverable (usernameless) passkey sign-ins.
    pub fn all_passkey_users(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT person, handle FROM passkey_users")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn add_passkey(&self, person: &str, display_name: &str, data: &str) -> Result<Passkey> {
        let conn = self.conn();
        person_role(&conn, person_id(person)?)?
            .ok_or_else(|| Error::NotFound(format!("{person} not found")))?;
        let id = ids::generate("pk");
        let now = timefmt::now();
        conn.execute(
            "INSERT INTO passkeys (id, person, display_name, data, create_time) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, person, display_name, data, now],
        )?;
        Ok(Passkey {
            path: format!("{person}/passkeys/{id}"),
            id,
            display_name: display_name.into(),
            create_time: now,
            last_used_time: None,
            data: data.into(),
        })
    }

    pub fn passkeys(&self, person: &str) -> Result<Vec<Passkey>> {
        person_id(person)?;
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, display_name, data, create_time, last_used_time FROM passkeys
             WHERE person = ?1 ORDER BY create_time",
        )?;
        let rows = stmt.query_map(params![person], |r| {
            let id: String = r.get(0)?;
            Ok(Passkey {
                path: format!("{person}/passkeys/{id}"),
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

    /// The apps a person has let see their personal records, as
    /// `people/{p}/app-grants/{app}` resources.
    pub fn person_app_grants(&self, person: &str) -> Result<Vec<Value>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT app_id, create_time FROM app_grants WHERE person = ?1 ORDER BY app_id",
        )?;
        let rows = stmt.query_map(params![person], |r| {
            let (app, time): (String, String) = (r.get(0)?, r.get(1)?);
            Ok(serde_json::json!({
                "path": format!("people/{person}/app-grants/{app}"),
                "app": format!("apps/{app}"),
                "create_time": time,
            }))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Lets an app's handlers and agents see a person's personal records.
    pub fn grant_app(&self, person: &str, app_id: &str) -> Result<Value> {
        self.app(app_id)?;
        match person_role(&self.conn(), person)? {
            Some(Role::Admin | Role::Member) => {}
            Some(Role::Guest) => {
                return Err(Error::FailedPrecondition(
                    "guests don't have personal records to share".into(),
                ))
            }
            None => return Err(Error::NotFound(format!("people/{person} not found"))),
        }
        self.conn().execute(
            "INSERT OR IGNORE INTO app_grants (app_id, person, create_time) VALUES (?1, ?2, ?3)",
            params![app_id, person, timefmt::now()],
        )?;
        self.person_app_grants(person)?
            .into_iter()
            .find(|g| g["app"] == format!("apps/{app_id}"))
            .ok_or_else(|| Error::Internal("grant vanished".into()))
    }

    pub fn revoke_app_grant(&self, person: &str, app_id: &str) -> Result<()> {
        let n = self.conn().execute(
            "DELETE FROM app_grants WHERE app_id = ?1 AND person = ?2",
            params![app_id, person],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!(
                "people/{person}/app-grants/{app_id} not found"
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
        let token = store
            .complete_setup("Ellis Homestead", "alex", "Alex")
            .unwrap();
        (store, token)
    }

    #[test]
    fn setup_runs_once_and_signs_in_the_admin() {
        let (store, token) = set_up();
        assert!(token.token.starts_with("hss_"));
        assert_eq!(
            store.authenticate(&token.token).unwrap(),
            Principal::Person {
                id: "alex".into(),
                role: Role::Admin
            }
        );
        assert_eq!(
            store.setting("homestead_name").unwrap().as_deref(),
            Some("Ellis Homestead")
        );
        assert!(store.complete_setup("Again", "sam", "Sam").is_err());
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
        let (store, _) = set_up();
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
        let token = store.issue_app_token("finance").unwrap();
        let app = store.authenticate(&token.token).unwrap();
        assert!(app.can(Access::Read, "receipts"));
        assert!(!app.can(Access::Write, "receipts"));
        assert!(app.can(Access::Write, "transactions"));
        assert!(!app.can(Access::Read, "photos"));
        assert!(!app.can_see_owner("people/alex"));

        store.delete_app("finance").unwrap();
        assert!(store.authenticate(&token.token).is_err());
    }

    #[test]
    fn invites_work_on_a_few_devices_then_stop() {
        let (store, _) = set_up();
        store
            .create(
                "people",
                Some("june"),
                json!({"display_name": "Grandma June", "role": "guest"}),
                "people/alex",
            )
            .unwrap();
        let (invite, secret) = store.create_invite("people/june", Some(2)).unwrap();
        assert!(store.claim_invite(&invite.id, "wrong", None).is_err());
        let phone = store
            .claim_invite(&invite.id, &secret, Some("iPhone"))
            .unwrap();
        store
            .claim_invite(&invite.id, &secret, Some("iPad"))
            .unwrap();
        assert!(store
            .claim_invite(&invite.id, &secret, Some("someone else"))
            .is_err());

        let june = store.authenticate(&phone.token).unwrap();
        assert!(!june.can(Access::Read, "photos"));
        assert_eq!(store.devices("people/june").unwrap().len(), 2);

        store.revoke_all_access("people/june").unwrap();
        assert!(store.authenticate(&phone.token).is_err());
        assert!(store.devices("people/june").unwrap().is_empty());
    }

    #[test]
    fn members_see_household_and_their_own() {
        let member = Principal::Person {
            id: "maya".into(),
            role: Role::Member,
        };
        assert!(member
            .check(Access::Write, "receipts", Some("household"))
            .is_ok());
        assert!(member
            .check(Access::Write, "receipts", Some("people/maya"))
            .is_ok());
        assert!(member
            .check(Access::Read, "receipts", Some("people/alex"))
            .is_err());
        assert!(member.check(Access::Write, "people", None).is_err());
        assert!(member
            .check(Access::Read, "people", Some("household"))
            .is_ok());
    }

    #[test]
    fn deleting_a_person_signs_them_out() {
        let (store, _) = set_up();
        store
            .create(
                "people",
                Some("sam"),
                json!({"display_name": "Sam", "role": "member"}),
                "people/alex",
            )
            .unwrap();
        let t = store.start_session("people/sam", Some("Laptop")).unwrap();
        store.authenticate(&t.token).unwrap();
        store.delete("people", "sam", None, "people/alex").unwrap();
        assert!(store.authenticate(&t.token).is_err());
    }

    #[test]
    fn auth_events_are_logged_newest_first() {
        let (store, _) = set_up();
        store
            .log_auth("people/alex", "app.create", "apps/finance")
            .unwrap();
        store
            .log_auth("people/alex", "invite.create", "people/june")
            .unwrap();
        let all = store.auth_events(None, 10).unwrap();
        assert_eq!(all[0].action, "invite.create");
        assert_eq!(store.auth_events(Some("people/june"), 10).unwrap().len(), 1);
    }

    #[test]
    fn passkeys_store_and_update() {
        let (store, _) = set_up();
        let h1 = store.passkey_handle("people/alex").unwrap();
        assert_eq!(h1, store.passkey_handle("people/alex").unwrap());
        let pk = store.add_passkey("people/alex", "MacBook", "{}").unwrap();
        store
            .touch_passkey("people/alex", &pk.id, "{\"n\":1}")
            .unwrap();
        assert_eq!(store.passkeys("people/alex").unwrap()[0].data, "{\"n\":1}");
        store.delete_passkey("people/alex", &pk.id).unwrap();
        assert!(store.passkeys("people/alex").unwrap().is_empty());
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

    #[test]
    fn onboarding_events_tracks_sessions_claims_and_revocations() {
        let (store, _) = set_up();
        let before = store.onboarding_events().unwrap();
        assert_eq!(before.session_count, 1);
        assert_eq!(before.recent_sessions.len(), 1);
        assert!(before.invites.is_empty());

        store
            .create(
                "people",
                Some("june"),
                json!({"display_name": "June", "role": "member"}),
                "people/alex",
            )
            .unwrap();
        let (inv, secret) = store.create_invite("people/june", None).unwrap();

        let unclaimed = store.onboarding_events().unwrap();
        assert_eq!(unclaimed.invites.len(), 1);
        assert_eq!(unclaimed.invites[0].id, inv.id);
        assert_eq!(unclaimed.invites[0].claimed_devices, 0);
        assert!(unclaimed.invites[0].claimed_by.is_none());
        assert!(unclaimed.invites[0].claim_time.is_none());

        let _claimed_tok = store
            .claim_invite(&inv.id, &secret, Some("June's iPhone"))
            .unwrap();
        let after = store.onboarding_events().unwrap();
        assert_eq!(after.session_count, 2);
        assert!(after
            .recent_sessions
            .iter()
            .any(|s| s.principal == "people/june"
                && s.kind == "device"
                && s.invite.as_deref() == Some(inv.id.as_str())));
        let tracked = after.invites.iter().find(|i| i.id == inv.id).unwrap();
        assert_eq!(tracked.claimed_devices, 1);
        assert_eq!(tracked.claimed_by.as_deref(), Some("people/june"));
        assert!(tracked.claim_time.is_some());

        // Revoking the device removes it from active sessions.
        let dev_id = store.devices("people/june").unwrap()[0].id.clone();
        store.remove_device("people/june", &dev_id).unwrap();
        let post_revoke = store.onboarding_events().unwrap();
        assert_eq!(post_revoke.session_count, 1);
        assert!(post_revoke
            .recent_sessions
            .iter()
            .all(|s| s.id != dev_id));
    }
}

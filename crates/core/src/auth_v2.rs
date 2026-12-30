//! Homestead Auth v2: isolated `superusers`, built-in `users` auth collection,
//! Argon2id password credentials, verification/reset/invite tokens, and auth settings.
//!
//! See `docs/auth-v2.md` for the full specification.

use std::sync::OnceLock;

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::{hash_secret, issue_kind, IssuedToken, SESSION_SECONDS};
use crate::store::{create_on_tx, get_row, Resource, Store};
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS superusers (
    id           TEXT PRIMARY KEY,
    email        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    display_name TEXT NOT NULL DEFAULT '',
    create_time  TEXT NOT NULL,
    update_time  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS auth_passwords (
    principal     TEXT PRIMARY KEY,
    password_hash TEXT NOT NULL,
    update_time   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS auth_verification_tokens (
    id            TEXT PRIMARY KEY,
    token_hash    TEXT NOT NULL UNIQUE,
    kind          TEXT NOT NULL,
    principal     TEXT,
    email         TEXT,
    groups_json   TEXT NOT NULL DEFAULT '[]',
    metadata_json TEXT NOT NULL DEFAULT '{}',
    created_by    TEXT NOT NULL,
    create_time   TEXT NOT NULL,
    expire_time   TEXT NOT NULL,
    consumed_time TEXT
);
CREATE INDEX IF NOT EXISTS auth_verif_by_principal ON auth_verification_tokens (principal);

CREATE TABLE IF NOT EXISTS auth_settings (
    id                         INTEGER PRIMARY KEY CHECK (id = 1),
    signup_mode                TEXT NOT NULL DEFAULT 'open',
    password_min_length        INTEGER NOT NULL DEFAULT 8,
    require_email_verification INTEGER NOT NULL DEFAULT 0,
    allow_passkeys             INTEGER NOT NULL DEFAULT 1,
    oauth_providers_json       TEXT NOT NULL DEFAULT '[]',
    update_time                TEXT NOT NULL
);
"#;

/// Maximum serialized byte size for optional invite `metadata` JSON object.
pub const MAX_INVITE_METADATA_BYTES: usize = 4096;

/// Default password reset token TTL: 30 minutes.
pub const PASSWORD_RESET_TTL_SECONDS: i64 = 30 * 60;
/// Default user invite token TTL: 7 days.
pub const USER_INVITE_TTL_SECONDS: i64 = 7 * 24 * 3600;
/// Default impersonation session TTL: 15 minutes (max 1 hour).
pub const DEFAULT_IMPERSONATION_TTL_SECONDS: i64 = 15 * 60;
pub const MAX_IMPERSONATION_TTL_SECONDS: i64 = 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignupMode {
    Open,
    InviteOnly,
    Closed,
}

impl SignupMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InviteOnly => "invite_only",
            Self::Closed => "closed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "open" => Ok(Self::Open),
            "invite_only" => Ok(Self::InviteOnly),
            "closed" => Ok(Self::Closed),
            other => Err(Error::invalid(format!(
                "signup_mode \"{other}\" must be \"open\", \"invite_only\", or \"closed\""
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuthSettings {
    pub signup_mode: SignupMode,
    pub password_min_length: usize,
    pub require_email_verification: bool,
    pub allow_passkeys: bool,
    pub oauth_providers: Vec<Value>,
    pub update_time: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AuthSettingsPatch {
    pub signup_mode: Option<SignupMode>,
    pub password_min_length: Option<usize>,
    pub require_email_verification: Option<bool>,
    pub allow_passkeys: Option<bool>,
    pub oauth_providers: Option<Vec<Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PublicAuthConfig {
    pub has_superuser: bool,
    pub signup_mode: SignupMode,
    pub password_min_length: usize,
    pub allow_passkeys: bool,
    pub oauth_providers: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Superuser {
    pub path: String,
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub create_time: String,
    pub update_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VerificationTokenResult {
    pub id: String,
    pub token: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    pub expire_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UserInvite {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    pub created_by: String,
    pub create_time: String,
    pub expire_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consumed_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub principal: Option<String>,
    pub status: String,
}

pub(crate) fn parse_invite_metadata(raw: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(raw).ok()? {
        Value::Object(map) if !map.is_empty() => Some(Value::Object(map)),
        _ => None,
    }
}

fn validate_invite_metadata(metadata: Option<&Value>) -> Result<(Option<Value>, String)> {
    match metadata {
        None | Some(Value::Null) => Ok((None, "{}".to_string())),
        Some(Value::Object(map)) => {
            if map.is_empty() {
                return Ok((None, "{}".to_string()));
            }
            let encoded = serde_json::to_string(map)
                .map_err(|e| Error::invalid(format!("invalid invite metadata: {e}")))?;
            if encoded.len() > MAX_INVITE_METADATA_BYTES {
                return Err(Error::invalid(format!(
                    "invite metadata must be at most {MAX_INVITE_METADATA_BYTES} bytes"
                )));
            }
            Ok((Some(Value::Object(map.clone())), encoded))
        }
        Some(_) => Err(Error::invalid("invite metadata must be a JSON object")),
    }
}

fn actor_context_for_path_on_tx(tx: &Connection, actor_path: &str) -> crate::policy::ActorContext {
    let principal = if let Some(id) = actor_path.strip_prefix("superusers/") {
        crate::auth::Principal::Superuser {
            id: id.to_string(),
            email: String::new(),
        }
    } else if let Some(id) = actor_path.strip_prefix("users/") {
        crate::auth::Principal::User {
            id: id.to_string(),
            email: None,
        }
    } else {
        crate::auth::Principal::Anonymous
    };
    let mut ctx = crate::policy::ActorContext::from_principal(&principal, false);
    if !actor_path.is_empty() && ctx.path == "anonymous" {
        ctx.path = actor_path.to_string();
        ctx.principal = actor_path.to_string();
    }
    if actor_path.starts_with("users/") {
        let groups = crate::groups::resolve_groups_conn(tx, actor_path).unwrap_or_default();
        ctx = ctx.with_resolved_groups(groups, Vec::new());
    }
    ctx
}

fn password_argon2() -> Argon2<'static> {
    // OWASP-recommended Argon2id baseline (19 MiB memory, 2 iterations, 1 lane).
    let params = Params::new(19 * 1024, 2, 1, None).expect("valid argon2id params");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

fn dummy_hash() -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| {
        hash_password("homestead-dummy-timing-equalizer-password")
            .expect("dummy password hash")
    })
}

pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut rand::thread_rng());
    password_argon2()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| Error::Internal(format!("password hashing failed: {e}")))
}

pub fn verify_password(password: &str, phc: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc) else {
        return false;
    };
    password_argon2()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub fn normalize_email(raw: &str) -> Result<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let Some((local, domain)) = trimmed.split_once('@') else {
        return Err(Error::invalid("a valid email address is required"));
    };
    if local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || trimmed.len() > 254
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(Error::invalid("a valid email address is required"));
    }
    Ok(trimmed)
}

fn validate_password_length(password: &str, min_len: usize) -> Result<()> {
    let min = min_len.clamp(6, 128);
    if password.chars().count() < min {
        return Err(Error::invalid(format!(
            "password must be at least {min} characters"
        )));
    }
    if password.len() > 1024 {
        return Err(Error::invalid("password is too long"));
    }
    Ok(())
}

fn row_to_superuser(r: &rusqlite::Row<'_>) -> rusqlite::Result<Superuser> {
    let id: String = r.get(0)?;
    Ok(Superuser {
        path: format!("superusers/{id}"),
        id,
        email: r.get(1)?,
        display_name: r.get(2)?,
        create_time: r.get(3)?,
        update_time: r.get(4)?,
    })
}

pub(crate) fn ensure_auth_settings_conn(conn: &Connection) -> Result<AuthSettings> {
    let row: Option<(String, i64, i64, i64, String, String)> = conn
        .query_row(
            "SELECT signup_mode, password_min_length, require_email_verification,
                    allow_passkeys, oauth_providers_json, update_time
             FROM auth_settings WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()?;
    if let Some((mode_s, min_len, req_verif, passkeys, providers_s, update_time)) = row {
        let signup_mode = SignupMode::parse(&mode_s).unwrap_or(SignupMode::Open);
        let oauth_providers: Vec<Value> = serde_json::from_str(&providers_s).unwrap_or_default();
        return Ok(AuthSettings {
            signup_mode,
            password_min_length: min_len.clamp(6, 128) as usize,
            require_email_verification: req_verif != 0,
            allow_passkeys: passkeys != 0,
            oauth_providers,
            update_time,
        });
    }
    let now = timefmt::now();
    conn.execute(
        "INSERT OR IGNORE INTO auth_settings
         (id, signup_mode, password_min_length, require_email_verification, allow_passkeys, oauth_providers_json, update_time)
         VALUES (1, 'open', 8, 0, 1, '[]', ?1)",
        params![now],
    )?;
    Ok(AuthSettings {
        signup_mode: SignupMode::Open,
        password_min_length: 8,
        require_email_verification: false,
        allow_passkeys: true,
        oauth_providers: Vec::new(),
        update_time: now,
    })
}

pub(crate) fn superuser_email_conn(conn: &Connection, id: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT email FROM superusers WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()?)
}

/// Returns `Some(optional_email)` if `users/{id}` exists, is not soft-deleted, and is not `disabled: true`.
pub(crate) fn active_user_email_conn(conn: &Connection, id: &str) -> Result<Option<Option<String>>> {
    let row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT data, delete_time FROM records WHERE collection = 'users' AND id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((data_s, None)) = row else {
        return Ok(None);
    };
    let Ok(val) = serde_json::from_str::<Value>(&data_s) else {
        return Ok(None);
    };
    if val
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Ok(None);
    }
    let email = val
        .get("email")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    Ok(Some(email))
}

pub(crate) fn find_user_id_by_email_conn(conn: &Connection, normalized_email: &str) -> Result<Option<String>> {
    let mut stmt = conn.prepare(
        "SELECT id, data FROM records WHERE collection = 'users' AND delete_time IS NULL",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (id, data_s) = row?;
        if let Ok(val) = serde_json::from_str::<Value>(&data_s) {
            if let Some(em) = val.get("email").and_then(Value::as_str) {
                if em.trim().eq_ignore_ascii_case(normalized_email) {
                    return Ok(Some(id));
                }
            }
        }
    }
    Ok(None)
}

fn set_password_conn(conn: &Connection, principal: &str, password_hash: &str) -> Result<()> {
    let now = timefmt::now();
    conn.execute(
        "INSERT INTO auth_passwords (principal, password_hash, update_time)
         VALUES (?1, ?2, ?3)
         ON CONFLICT (principal) DO UPDATE SET password_hash = excluded.password_hash, update_time = excluded.update_time",
        params![principal, password_hash, now],
    )?;
    Ok(())
}

fn password_hash_conn(conn: &Connection, principal: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT password_hash FROM auth_passwords WHERE principal = ?1",
            params![principal],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn log_event_conn(conn: &Connection, actor: &str, action: &str, target: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO auth_events (time, actor, action, target) VALUES (?1, ?2, ?3, ?4)",
        params![timefmt::now(), actor, action, target],
    )?;
    Ok(())
}

/// Returns true if `account_path` (`superusers/{id}` or `users/{id}`) refers to an active,
/// non-deleted, non-disabled account.
pub(crate) fn account_active_conn(conn: &Connection, account_path: &str) -> Result<bool> {
    if let Some(su_id) = account_path.strip_prefix("superusers/") {
        return Ok(superuser_email_conn(conn, su_id)?.is_some());
    }
    if let Some(uid) = account_path.strip_prefix("users/") {
        return Ok(active_user_email_conn(conn, uid)?.is_some());
    }
    Ok(false)
}

/// Returns the display name for `superusers/{id}` or `users/{id}`, if present.
pub fn account_display_name_conn(
    conn: &Connection,
    account_path: &str,
) -> Result<Option<String>> {
    if let Some(su_id) = account_path.strip_prefix("superusers/") {
        return Ok(conn
            .query_row(
                "SELECT display_name FROM superusers WHERE id = ?1",
                params![su_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .filter(|s| !s.is_empty()));
    }
    if let Some(uid) = account_path.strip_prefix("users/") {
        let data: Option<String> = conn
            .query_row(
                "SELECT data FROM records WHERE collection = 'users' AND id = ?1 AND delete_time IS NULL",
                params![uid],
                |r| r.get(0),
            )
            .optional()?;
        return Ok(data.and_then(|raw| {
            serde_json::from_str::<Value>(&raw)
                .ok()
                .and_then(|v| v.get("display_name").and_then(Value::as_str).map(String::from))
        }));
    }
    Ok(None)
}

fn revoke_sessions_conn(
    conn: &Connection,
    principal: &str,
    except_token_hash: Option<&str>,
) -> Result<usize> {
    let now = timefmt::now();
    let n = match except_token_hash {
        Some(keep) => conn.execute(
            "UPDATE tokens SET revoke_time = ?2
             WHERE principal = ?1 AND revoke_time IS NULL AND hash != ?3",
            params![principal, now, keep],
        )?,
        None => conn.execute(
            "UPDATE tokens SET revoke_time = ?2
             WHERE principal = ?1 AND revoke_time IS NULL",
            params![principal, now],
        )?,
    };
    Ok(n)
}

impl Store {
    /// Returns true if `account_path` (`superusers/{id}` or `users/{id}`) exists and is active.
    pub fn account_active(&self, account_path: &str) -> Result<bool> {
        account_active_conn(&self.conn(), account_path)
    }

    /// Returns the display name for `superusers/{id}` or `users/{id}`, if present.
    pub fn account_display_name(&self, account_path: &str) -> Result<Option<String>> {
        account_display_name_conn(&self.conn(), account_path)
    }

    /// Reads instance authentication settings (initializing defaults on first access).
    pub fn auth_settings(&self) -> Result<AuthSettings> {
        ensure_auth_settings_conn(&self.conn())
    }

    /// Sets the initial `signup_mode` on a brand-new database where `auth_settings` has not
    /// been initialized yet (e.g. `Open` or `InviteOnly`).
    pub fn ensure_default_signup_mode(&self, mode: SignupMode) -> Result<()> {
        let conn = self.conn();
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM auth_settings WHERE id = 1)",
            [],
            |r| r.get(0),
        )?;
        if !exists {
            conn.execute(
                "INSERT INTO auth_settings
                 (id, signup_mode, password_min_length, require_email_verification, allow_passkeys, oauth_providers_json, update_time)
                 VALUES (1, ?1, 8, 0, 1, '[]', ?2)",
                params![mode.as_str(), timefmt::now()],
            )?;
        }
        Ok(())
    }

    /// Updates instance authentication settings (operator-only).
    pub fn update_auth_settings(
        &self,
        patch: AuthSettingsPatch,
        actor: &str,
    ) -> Result<AuthSettings> {
        let conn = self.conn();
        let mut cur = ensure_auth_settings_conn(&conn)?;
        if let Some(m) = patch.signup_mode {
            cur.signup_mode = m;
        }
        if let Some(min_len) = patch.password_min_length {
            if !(6..=128).contains(&min_len) {
                return Err(Error::invalid(
                    "password_min_length must be between 6 and 128",
                ));
            }
            cur.password_min_length = min_len;
        }
        if let Some(req) = patch.require_email_verification {
            cur.require_email_verification = req;
        }
        if let Some(pk) = patch.allow_passkeys {
            cur.allow_passkeys = pk;
        }
        if let Some(providers) = patch.oauth_providers {
            cur.oauth_providers = providers;
        }
        cur.update_time = timefmt::now();
        let providers_json = serde_json::to_string(&cur.oauth_providers)
            .map_err(|e| Error::Internal(e.to_string()))?;
        conn.execute(
            "UPDATE auth_settings
             SET signup_mode = ?1,
                 password_min_length = ?2,
                 require_email_verification = ?3,
                 allow_passkeys = ?4,
                 oauth_providers_json = ?5,
                 update_time = ?6
             WHERE id = 1",
            params![
                cur.signup_mode.as_str(),
                cur.password_min_length as i64,
                if cur.require_email_verification { 1 } else { 0 },
                if cur.allow_passkeys { 1 } else { 0 },
                providers_json,
                cur.update_time,
            ],
        )?;
        log_event_conn(&conn, actor, "auth.settings.update", "auth/settings")?;
        Ok(cur)
    }

    /// Safe public auth metadata for login/signup UIs.
    pub fn public_auth_config(&self) -> Result<PublicAuthConfig> {
        let conn = self.conn();
        let settings = ensure_auth_settings_conn(&conn)?;
        let su_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM superusers", [], |r| r.get(0))?;
        let mut oauth_providers = crate::oauth_providers::public_oauth_providers_conn(&conn)?;
        if oauth_providers.is_empty() && !settings.oauth_providers.is_empty() {
            oauth_providers = settings.oauth_providers;
        }
        Ok(PublicAuthConfig {
            has_superuser: su_count > 0,
            signup_mode: settings.signup_mode,
            password_min_length: settings.password_min_length,
            allow_passkeys: settings.allow_passkeys,
            oauth_providers,
        })
    }

    /// Number of configured superusers.
    pub fn superuser_count(&self) -> Result<i64> {
        Ok(self
            .conn()
            .query_row("SELECT COUNT(*) FROM superusers", [], |r| r.get(0))?)
    }

    pub fn has_superuser(&self) -> Result<bool> {
        Ok(self.superuser_count()? > 0)
    }

    /// Lists all superusers ordered by creation time.
    pub fn list_superusers(&self) -> Result<Vec<Superuser>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, email, display_name, create_time, update_time
             FROM superusers ORDER BY create_time ASC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_superuser)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn get_superuser(&self, id: &str) -> Result<Superuser> {
        let clean = id.strip_prefix("superusers/").unwrap_or(id);
        self.conn()
            .query_row(
                "SELECT id, email, display_name, create_time, update_time
                 FROM superusers WHERE id = ?1",
                params![clean],
                row_to_superuser,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("superusers/{clean} not found")))
    }

    pub fn find_superuser_by_email(&self, email: &str) -> Result<Option<Superuser>> {
        let norm = normalize_email(email)?;
        Ok(self
            .conn()
            .query_row(
                "SELECT id, email, display_name, create_time, update_time
                 FROM superusers WHERE email = ?1 COLLATE NOCASE",
                params![norm],
                row_to_superuser,
            )
            .optional()?)
    }

    /// Creates a new isolated superuser with an Argon2id password hash.
    pub fn create_superuser(
        &self,
        email: &str,
        password: &str,
        display_name: Option<&str>,
        actor: &str,
    ) -> Result<Superuser> {
        self.create_superuser_with_id(None, email, Some(password), display_name, actor)
    }

    /// Creates a new isolated superuser with an optional caller-chosen ID and optional password.
    pub fn create_superuser_with_id(
        &self,
        id: Option<&str>,
        email: &str,
        password: Option<&str>,
        display_name: Option<&str>,
        actor: &str,
    ) -> Result<Superuser> {
        let norm = normalize_email(email)?;
        let hash = match password {
            Some(pw) => {
                let min_len = self.auth_settings()?.password_min_length;
                validate_password_length(pw, min_len)?;
                Some(hash_password(pw)?)
            }
            None => None,
        };
        let id = match id {
            Some(raw) => {
                ids::validate(raw)?;
                raw.to_string()
            }
            None => ids::generate("su"),
        };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM superusers WHERE email = ?1 COLLATE NOCASE OR id = ?2)",
            params![norm, id],
            |r| r.get(0),
        )?;
        if exists {
            return Err(Error::AlreadyExists(format!(
                "superuser \"{norm}\" already exists"
            )));
        }
        let now = timefmt::now();
        let name = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| norm.split('@').next().unwrap_or("Admin"))
            .to_string();
        tx.execute(
            "INSERT INTO superusers (id, email, display_name, create_time, update_time)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![id, norm, name, now],
        )?;
        let path = format!("superusers/{id}");
        if let Some(h) = &hash {
            set_password_conn(&tx, &path, h)?;
        }
        crate::groups::ensure_builtin_groups_conn(&tx)?;
        tx.execute(
            "INSERT OR IGNORE INTO group_members (group_id, member, role, expire_time, create_time)
             VALUES ('admins', ?1, 'manager', NULL, ?2)",
            params![path, now],
        )?;
        log_event_conn(&tx, actor, "superuser.create", &path)?;
        tx.commit()?;
        drop(conn);
        self.invalidate_group_cache();
        Ok(Superuser {
            path,
            id,
            email: norm,
            display_name: name,
            create_time: now.clone(),
            update_time: now,
        })
    }

    /// Creates or updates a superuser by email (used by CLI `superuser upsert` and env bootstrap).
    pub fn upsert_superuser(
        &self,
        email: &str,
        password: &str,
        display_name: Option<&str>,
        actor: &str,
    ) -> Result<Superuser> {
        let norm = normalize_email(email)?;
        let min_len = self.auth_settings()?.password_min_length;
        validate_password_length(password, min_len)?;
        let hash = hash_password(password)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let existing: Option<Superuser> = tx
            .query_row(
                "SELECT id, email, display_name, create_time, update_time
                 FROM superusers WHERE email = ?1 COLLATE NOCASE",
                params![norm],
                row_to_superuser,
            )
            .optional()?;
        let now = timefmt::now();
        let su = if let Some(mut cur) = existing {
            if let Some(dn) = display_name.map(str::trim).filter(|s| !s.is_empty()) {
                cur.display_name = dn.to_string();
            }
            cur.update_time = now.clone();
            tx.execute(
                "UPDATE superusers SET display_name = ?2, update_time = ?3 WHERE id = ?1",
                params![cur.id, cur.display_name, cur.update_time],
            )?;
            set_password_conn(&tx, &cur.path, &hash)?;
            log_event_conn(&tx, actor, "superuser.upsert", &cur.path)?;
            cur
        } else {
            let id = ids::generate("su");
            let name = display_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| norm.split('@').next().unwrap_or("Admin"))
                .to_string();
            tx.execute(
                "INSERT INTO superusers (id, email, display_name, create_time, update_time)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                params![id, norm, name, now],
            )?;
            let path = format!("superusers/{id}");
            set_password_conn(&tx, &path, &hash)?;
            log_event_conn(&tx, actor, "superuser.create", &path)?;
            Superuser {
                path,
                id,
                email: norm,
                display_name: name,
                create_time: now.clone(),
                update_time: now,
            }
        };
        tx.commit()?;
        Ok(su)
    }

    /// Deletes a superuser by ID or email, revoking all sessions and credentials.
    /// Refuses to delete the last remaining superuser.
    pub fn delete_superuser(&self, id_or_email: &str, actor: &str) -> Result<()> {
        let key = id_or_email
            .trim()
            .strip_prefix("superusers/")
            .unwrap_or(id_or_email.trim());
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let su: Superuser = tx
            .query_row(
                "SELECT id, email, display_name, create_time, update_time
                 FROM superusers WHERE id = ?1 OR email = ?1 COLLATE NOCASE",
                params![key],
                row_to_superuser,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("superuser \"{id_or_email}\" not found")))?;
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM superusers", [], |r| r.get(0))?;
        if count <= 1 {
            return Err(Error::FailedPrecondition(
                "cannot delete the last remaining superuser".into(),
            ));
        }
        revoke_sessions_conn(&tx, &su.path, None)?;
        tx.execute(
            "DELETE FROM auth_passwords WHERE principal = ?1",
            params![su.path],
        )?;
        tx.execute("DELETE FROM superusers WHERE id = ?1", params![su.id])?;
        log_event_conn(&tx, actor, "superuser.delete", &su.path)?;
        tx.commit()?;
        Ok(())
    }

    /// First-run bootstrap: creates the first superuser and returns an operator session token.
    /// Fails once any superuser already exists.
    pub fn bootstrap_superuser(
        &self,
        email: &str,
        password: &str,
        display_name: Option<&str>,
    ) -> Result<(Superuser, IssuedToken)> {
        if self.has_superuser()? {
            return Err(Error::FailedPrecondition(
                "a superuser already exists; sign in instead".into(),
            ));
        }
        let su = self.create_superuser(email, password, display_name, "bootstrap")?;
        let conn = self.conn();
        conn.execute(
            "INSERT OR IGNORE INTO settings (key, value) VALUES ('setup_time', ?1)",
            params![timefmt::now()],
        )?;
        let token = issue_kind(&conn, "superuser_session", &su.path, Some(SESSION_SECONDS))?;
        log_event_conn(&conn, &su.path, "superuser.bootstrap", &su.path)?;
        Ok((su, token))
    }

    /// Authenticates a superuser with email + password (timing-safe against unknown emails).
    pub fn sign_in_superuser_with_password(
        &self,
        email: &str,
        password: &str,
    ) -> Result<(Superuser, IssuedToken)> {
        let invalid = || Error::Unauthenticated("invalid email or password".into());
        let Ok(norm) = normalize_email(email) else {
            let _ = verify_password(password, dummy_hash());
            return Err(invalid());
        };
        let conn = self.conn();
        let su: Option<Superuser> = conn
            .query_row(
                "SELECT id, email, display_name, create_time, update_time
                 FROM superusers WHERE email = ?1 COLLATE NOCASE",
                params![norm],
                row_to_superuser,
            )
            .optional()?;
        let Some(su) = su else {
            let _ = verify_password(password, dummy_hash());
            return Err(invalid());
        };
        let stored_hash = password_hash_conn(&conn, &su.path)?;
        let ok = match stored_hash.as_deref() {
            Some(h) => verify_password(password, h),
            None => {
                let _ = verify_password(password, dummy_hash());
                false
            }
        };
        if !ok {
            let _ = log_event_conn(&conn, &su.path, "superuser.signin_failed", &su.path);
            return Err(invalid());
        }
        let token = issue_kind(&conn, "superuser_session", &su.path, Some(SESSION_SECONDS))?;
        log_event_conn(&conn, &su.path, "superuser.signin", &su.path)?;
        Ok((su, token))
    }

    /// Looks up a live user record in the `users` collection by case-insensitive email.
    pub fn find_user_by_email(&self, email: &str) -> Result<Option<Resource>> {
        let norm = normalize_email(email)?;
        let conn = self.conn();
        let Some(id) = find_user_id_by_email_conn(&conn, &norm)? else {
            return Ok(None);
        };
        Ok(Some(get_row(&conn, "users", &id)?))
    }

    /// Self-service user registration (`POST /v1/auth:signUp`). Enforces `signup_mode`,
    /// email uniqueness, password strength, and optional invite token consumption.
    pub fn sign_up_user(
        &self,
        email: &str,
        password: &str,
        display_name: Option<&str>,
        invite_token: Option<&str>,
    ) -> Result<(Resource, IssuedToken)> {
        let norm = normalize_email(email)?;
        let settings = self.auth_settings()?;
        validate_password_length(password, settings.password_min_length)?;
        let hash = hash_password(password)?;
        let name = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| norm.split('@').next().unwrap_or("User"))
            .to_string();

        let mut conn = self.conn();
        let tx = conn.transaction()?;

        struct RedeemedInvite {
            id: Option<String>,
            groups: Vec<String>,
            metadata: Option<Value>,
        }
        let redeemed_invite = match settings.signup_mode {
            SignupMode::Closed => {
                return Err(Error::PermissionDenied(
                    "self-service sign-up is disabled".into(),
                ));
            }
            SignupMode::InviteOnly => {
                let raw = invite_token
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        Error::PermissionDenied("an invite token is required to sign up".into())
                    })?;
                struct InviteRow {
                    id: String,
                    bound_email: Option<String>,
                    groups_json: String,
                    metadata_json: String,
                    expire_time: String,
                    consumed: Option<String>,
                }
                let row: Option<InviteRow> = tx
                    .query_row(
                        "SELECT id, email, groups_json, metadata_json, expire_time, consumed_time
                         FROM auth_verification_tokens
                         WHERE token_hash = ?1 AND kind = 'user_invite'",
                        params![hash_secret(raw)],
                        |r| {
                            Ok(InviteRow {
                                id: r.get(0)?,
                                bound_email: r.get(1)?,
                                groups_json: r.get(2)?,
                                metadata_json: r.get(3)?,
                                expire_time: r.get(4)?,
                                consumed: r.get(5)?,
                            })
                        },
                    )
                    .optional()?;
                let InviteRow {
                    id,
                    bound_email,
                    groups_json,
                    metadata_json,
                    expire_time,
                    consumed,
                } = row.ok_or_else(|| {
                    Error::PermissionDenied("invite token is invalid or expired".into())
                })?;
                if consumed.is_some() || expire_time <= timefmt::now() {
                    return Err(Error::PermissionDenied(
                        "invite token is invalid or expired".into(),
                    ));
                }
                if let Some(expected) = bound_email.as_deref().filter(|s| !s.is_empty()) {
                    if !expected.eq_ignore_ascii_case(&norm) {
                        return Err(Error::PermissionDenied(
                            "invite token is bound to a different email address".into(),
                        ));
                    }
                }
                let groups: Vec<String> = serde_json::from_str(&groups_json).unwrap_or_default();
                let metadata = parse_invite_metadata(&metadata_json);
                RedeemedInvite {
                    id: Some(id),
                    groups,
                    metadata,
                }
            }
            SignupMode::Open => RedeemedInvite {
                id: None,
                groups: Vec::new(),
                metadata: None,
            },
        };
        let RedeemedInvite {
            id: invite_id,
            groups: invite_groups,
            metadata: invite_metadata,
        } = redeemed_invite;

        if find_user_id_by_email_conn(&tx, &norm)?.is_some() {
            return Err(Error::AlreadyExists(format!(
                "a user with email \"{norm}\" already exists"
            )));
        }

        let user_id = ids::generate("us");
        let user_path = format!("users/{user_id}");
        let body = json!({
            "email": norm,
            "email_verified": false,
            "display_name": name,
            "disabled": false,
            "owner": user_path,
        });
        let user = create_on_tx(&tx, "users", Some(&user_id), body, &user_path, None)?;
        let user_path_str = user.path();
        set_password_conn(&tx, &user_path_str, &hash)?;
        let now = timefmt::now();
        if let Some(ref inv_id) = invite_id {
            tx.execute(
                "UPDATE auth_verification_tokens SET consumed_time = ?2, principal = ?3 WHERE id = ?1",
                params![inv_id, now, user_path_str],
            )?;
        }
        let mut added_groups = false;
        for g in &invite_groups {
            let gid = crate::groups::bare_group_id(g);
            if gid.is_empty() {
                continue;
            }
            let exists: Option<i64> = tx
                .query_row("SELECT 1 FROM groups WHERE id = ?1", params![gid], |r| r.get(0))
                .optional()?;
            if exists.is_some() {
                tx.execute(
                    "INSERT OR IGNORE INTO group_members (group_id, member, role, expire_time, create_time)
                     VALUES (?1, ?2, 'member', NULL, ?3)",
                    params![gid, user_path_str, now],
                )?;
                added_groups = true;
            }
        }
        let resolved_groups = if added_groups {
            crate::groups::resolve_groups_conn(&tx, &user_path_str).unwrap_or_default()
        } else {
            Vec::new()
        };
        let actor_ctx = crate::policy::ActorContext::from_principal(
            &crate::auth::Principal::User {
                id: user_id.clone(),
                email: Some(norm.clone()),
            },
            false,
        )
        .with_resolved_groups(resolved_groups, Vec::new());
        let extra_payload = invite_id.as_ref().map(|inv_id| {
            let mut inv_obj = json!({
                "id": inv_id,
                "groups": invite_groups,
            });
            if let Some(ref meta) = invite_metadata {
                inv_obj["metadata"] = meta.clone();
            }
            json!({ "invite": inv_obj })
        });
        let outbox_ctx = crate::hooks::OutboxEventContext {
            actor: actor_ctx,
            actor_path: user_path_str.clone(),
            changed_fields: vec![
                "email".into(),
                "email_verified".into(),
                "display_name".into(),
                "disabled".into(),
                "owner".into(),
            ],
            max_trigger_depth: crate::hooks::DEFAULT_MAX_TRIGGER_DEPTH,
            extra_payload,
        };
        let enqueued = crate::hooks::enqueue_after_hooks_on_tx(
            &tx,
            "users",
            crate::hooks::HookEvent::AfterCreate,
            &user,
            None,
            &outbox_ctx,
        )?;
        let token = issue_kind(&tx, "user_session", &user_path_str, Some(SESSION_SECONDS))?;
        log_event_conn(&tx, &user_path_str, "user.signup", &user_path_str)?;
        tx.commit()?;
        drop(conn);
        if added_groups {
            self.invalidate_group_cache();
        }
        self.notify_latest_change();
        self.notify_outbox_invocations(&enqueued);
        Ok((user, token))
    }

    /// Operator user creation (`POST /v1/users`) with optional initial password.
    pub fn create_user_admin(
        &self,
        id: Option<&str>,
        mut body: Value,
        password: Option<&str>,
        actor: &str,
    ) -> Result<Resource> {
        let obj = body
            .as_object_mut()
            .ok_or_else(|| Error::invalid("user body must be a JSON object"))?;
        let norm_email = match obj.get("email").and_then(Value::as_str) {
            Some(raw) if !raw.trim().is_empty() => {
                let norm = normalize_email(raw)?;
                obj.insert("email".into(), Value::String(norm.clone()));
                Some(norm)
            }
            _ => None,
        };
        if !obj.contains_key("email_verified") {
            obj.insert("email_verified".into(), Value::Bool(false));
        }
        if !obj.contains_key("disabled") {
            obj.insert("disabled".into(), Value::Bool(false));
        }
        let pw_hash = match password {
            Some(pw) => {
                let min_len = self.auth_settings()?.password_min_length;
                validate_password_length(pw, min_len)?;
                Some(hash_password(pw)?)
            }
            None => None,
        };

        let chosen_id = match id {
            Some(explicit) => {
                ids::validate(explicit)?;
                explicit.to_string()
            }
            None => ids::generate("us"),
        };
        if !obj.contains_key("owner") {
            obj.insert("owner".into(), Value::String(format!("users/{chosen_id}")));
        }

        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if let Some(ref em) = norm_email {
            if find_user_id_by_email_conn(&tx, em)?.is_some() {
                return Err(Error::AlreadyExists(format!(
                    "a user with email \"{em}\" already exists"
                )));
            }
        }
        let user = create_on_tx(&tx, "users", Some(&chosen_id), body, actor, None)?;
        let user_path_str = user.path();
        if let Some(hash) = pw_hash {
            set_password_conn(&tx, &user_path_str, &hash)?;
        }
        log_event_conn(&tx, actor, "user.create", &user_path_str)?;
        tx.commit()?;
        drop(conn);
        self.notify_latest_change();
        Ok(user)
    }

    /// Authenticates an end-user with email + password (timing-safe against unknown emails).
    pub fn sign_in_user_with_password(
        &self,
        email: &str,
        password: &str,
    ) -> Result<(Resource, IssuedToken)> {
        let invalid = || Error::Unauthenticated("invalid email or password".into());
        let Ok(norm) = normalize_email(email) else {
            let _ = verify_password(password, dummy_hash());
            return Err(invalid());
        };
        let conn = self.conn();
        let Some(user_id) = find_user_id_by_email_conn(&conn, &norm)? else {
            let _ = verify_password(password, dummy_hash());
            return Err(invalid());
        };
        let user = get_row(&conn, "users", &user_id)?;
        if user.delete_time.is_some()
            || user
                .data
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        {
            let _ = verify_password(password, dummy_hash());
            return Err(Error::PermissionDenied("this account is disabled".into()));
        }
        let user_path_str = user.path();
        let stored_hash = password_hash_conn(&conn, &user_path_str)?;
        let ok = match stored_hash.as_deref() {
            Some(h) => verify_password(password, h),
            None => {
                let _ = verify_password(password, dummy_hash());
                false
            }
        };
        if !ok {
            let _ = log_event_conn(&conn, &user_path_str, "user.signin_failed", &user_path_str);
            return Err(invalid());
        }
        let token = issue_kind(&conn, "user_session", &user_path_str, Some(SESSION_SECONDS))?;
        log_event_conn(&conn, &user_path_str, "user.signin", &user_path_str)?;
        Ok((user, token))
    }

    /// Verifies `current_password` and updates the password hash for a user or superuser.
    pub fn change_password(
        &self,
        principal_path: &str,
        current_password: &str,
        new_password: &str,
        current_token: Option<&str>,
        revoke_other_sessions: bool,
    ) -> Result<()> {
        let min_len = self.auth_settings()?.password_min_length;
        validate_password_length(new_password, min_len)?;
        let conn = self.conn();
        let stored = password_hash_conn(&conn, principal_path)?;
        let ok = match stored.as_deref() {
            Some(h) => verify_password(current_password, h),
            None => {
                let _ = verify_password(current_password, dummy_hash());
                false
            }
        };
        if !ok {
            return Err(Error::Unauthenticated(
                "current password is incorrect".into(),
            ));
        }
        let new_hash = hash_password(new_password)?;
        set_password_conn(&conn, principal_path, &new_hash)?;
        if revoke_other_sessions {
            let keep_hash = current_token.map(hash_secret);
            revoke_sessions_conn(&conn, principal_path, keep_hash.as_deref())?;
        }
        log_event_conn(&conn, principal_path, "auth.password_change", principal_path)?;
        Ok(())
    }

    /// Operator password set/rotation (`POST /v1/users/{id}:setPassword`).
    pub fn set_password_admin(
        &self,
        principal_path: &str,
        new_password: &str,
        revoke_sessions: bool,
        actor: &str,
    ) -> Result<()> {
        if let Some(uid) = principal_path.strip_prefix("users/") {
            let user = self.get("users", uid)?;
            if user.delete_time.is_some() {
                return Err(Error::NotFound(format!("users/{uid} not found")));
            }
        } else if let Some(suid) = principal_path.strip_prefix("superusers/") {
            self.get_superuser(suid)?;
        } else {
            return Err(Error::invalid("principal must be users/{id} or superusers/{id}"));
        }
        let min_len = self.auth_settings()?.password_min_length;
        validate_password_length(new_password, min_len)?;
        let new_hash = hash_password(new_password)?;
        let conn = self.conn();
        set_password_conn(&conn, principal_path, &new_hash)?;
        if revoke_sessions {
            revoke_sessions_conn(&conn, principal_path, None)?;
        }
        log_event_conn(&conn, actor, "auth.password_set", principal_path)?;
        Ok(())
    }

    /// Creates a one-time hashed verification token (`password_reset`, `email_verify`, or `user_invite`).
    pub fn create_verification_token(
        &self,
        kind: &str,
        principal: Option<&str>,
        email: Option<&str>,
        ttl_secs: i64,
        actor: &str,
    ) -> Result<VerificationTokenResult> {
        self.create_verification_token_with_options(
            kind, principal, email, &[], None, ttl_secs, actor,
        )
    }

    /// Creates a `user_invite` token with optional initial `groups` assigned atomically on sign-up.
    pub fn create_user_invite(
        &self,
        email: Option<&str>,
        groups: &[String],
        ttl_secs: i64,
        actor: &str,
    ) -> Result<VerificationTokenResult> {
        self.create_user_invite_with_metadata(email, groups, None, ttl_secs, actor)
    }

    /// Creates a `user_invite` token with optional initial `groups` and app-defined `metadata`
    /// (forwarded to `auth_invite_created` hooks and attached as `invite.metadata` on `users` `after_create`).
    pub fn create_user_invite_with_metadata(
        &self,
        email: Option<&str>,
        groups: &[String],
        metadata: Option<&Value>,
        ttl_secs: i64,
        actor: &str,
    ) -> Result<VerificationTokenResult> {
        self.create_verification_token_with_options(
            "user_invite",
            None,
            email,
            groups,
            metadata,
            ttl_secs,
            actor,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_verification_token_with_options(
        &self,
        kind: &str,
        principal: Option<&str>,
        email: Option<&str>,
        groups: &[String],
        metadata: Option<&Value>,
        ttl_secs: i64,
        actor: &str,
    ) -> Result<VerificationTokenResult> {
        let norm_email = match email.map(str::trim).filter(|s| !s.is_empty()) {
            Some(e) => Some(normalize_email(e)?),
            None => None,
        };
        let (clean_metadata, metadata_json) = validate_invite_metadata(metadata)?;
        let mut canon_groups: Vec<String> = Vec::new();
        for g in groups {
            let trimmed = g.trim();
            if trimmed.is_empty() {
                continue;
            }
            let canon = crate::groups::canonical_group_path(trimmed);
            if !canon_groups.contains(&canon) {
                canon_groups.push(canon);
            }
        }
        let id = ids::generate("vt");
        let raw_token = format!("hbv_{}", ids::random(32));
        let now = timefmt::now();
        let expire_time = timefmt::after(ttl_secs.clamp(60, 30 * 24 * 3600));
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for g in &canon_groups {
            let gid = crate::groups::bare_group_id(g);
            let exists: Option<i64> = tx
                .query_row("SELECT 1 FROM groups WHERE id = ?1", params![gid], |r| r.get(0))
                .optional()?;
            if exists.is_none() {
                return Err(Error::NotFound(format!("{g} not found")));
            }
        }
        let groups_json = serde_json::to_string(&canon_groups).unwrap_or_else(|_| "[]".into());
        tx.execute(
            "INSERT INTO auth_verification_tokens
             (id, token_hash, kind, principal, email, groups_json, metadata_json, created_by, create_time, expire_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                id,
                hash_secret(&raw_token),
                kind,
                principal,
                norm_email,
                groups_json,
                metadata_json,
                actor,
                now,
                expire_time
            ],
        )?;
        let auth_event = match kind {
            "user_invite" => Some(crate::hooks::HookEvent::AuthInviteCreated),
            "password_reset" => Some(crate::hooks::HookEvent::AuthPasswordResetRequested),
            "email_verify" => Some(crate::hooks::HookEvent::AuthEmailVerificationRequested),
            _ => None,
        };
        let enqueued = if let Some(ev) = auth_event {
            let actor_ctx = actor_context_for_path_on_tx(&tx, actor);
            crate::hooks::enqueue_auth_hooks_on_tx(
                &tx,
                ev,
                &crate::hooks::AuthHookEventInput {
                    token_id: &id,
                    token_kind: kind,
                    verification_token: &raw_token,
                    email: norm_email.as_deref(),
                    principal,
                    groups: &canon_groups,
                    metadata: clean_metadata.as_ref(),
                    expire_time: &expire_time,
                    created_by: actor,
                    actor: &actor_ctx,
                },
            )?
        } else {
            Vec::new()
        };
        log_event_conn(
            &tx,
            actor,
            &format!("auth.{kind}.create"),
            principal.or(norm_email.as_deref()).unwrap_or(&id),
        )?;
        tx.commit()?;
        drop(conn);
        if !enqueued.is_empty() {
            self.notify_outbox_invocations(&enqueued);
        }
        Ok(VerificationTokenResult {
            id,
            token: raw_token,
            kind: kind.to_string(),
            principal: principal.map(str::to_string),
            email: norm_email,
            groups: canon_groups,
            metadata: clean_metadata,
            expire_time,
        })
    }

    /// Lists `user_invite` tokens (metadata only; never returns token secrets).
    pub fn list_user_invites(&self, created_by: Option<&str>) -> Result<Vec<UserInvite>> {
        let now = timefmt::now();
        let conn = self.conn();
        let mut out = Vec::new();
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<UserInvite> {
            let groups_json: String = r.get(2)?;
            let metadata_json: String = r.get(3)?;
            let expire_time: String = r.get(6)?;
            let consumed_time: Option<String> = r.get(7)?;
            let status = if consumed_time.is_some() {
                "accepted".to_string()
            } else if expire_time <= now {
                "expired".to_string()
            } else {
                "pending".to_string()
            };
            Ok(UserInvite {
                id: r.get(0)?,
                email: r.get(1)?,
                groups: serde_json::from_str(&groups_json).unwrap_or_default(),
                metadata: parse_invite_metadata(&metadata_json),
                created_by: r.get(4)?,
                create_time: r.get(5)?,
                expire_time,
                consumed_time,
                principal: r.get(8)?,
                status,
            })
        };
        if let Some(creator) = created_by {
            let mut stmt = conn.prepare(
                "SELECT id, email, groups_json, metadata_json, created_by, create_time, expire_time, consumed_time, principal
                 FROM auth_verification_tokens
                 WHERE kind = 'user_invite' AND created_by = ?1
                 ORDER BY create_time DESC",
            )?;
            let rows = stmt.query_map(params![creator], map_row)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, email, groups_json, metadata_json, created_by, create_time, expire_time, consumed_time, principal
                 FROM auth_verification_tokens
                 WHERE kind = 'user_invite'
                 ORDER BY create_time DESC",
            )?;
            let rows = stmt.query_map([], map_row)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    /// Revokes (deletes) an unconsumed `user_invite` token.
    pub fn revoke_user_invite(
        &self,
        id: &str,
        actor: &str,
        only_if_created_by: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn();
        let row: Option<(String, Option<String>)> = conn
            .query_row(
                "SELECT created_by, consumed_time
                 FROM auth_verification_tokens
                 WHERE id = ?1 AND kind = 'user_invite'",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((created_by, consumed_time)) = row else {
            return Err(Error::NotFound(format!("invite \"{id}\" not found")));
        };
        if let Some(expected_creator) = only_if_created_by {
            if created_by != expected_creator {
                return Err(Error::PermissionDenied(
                    "you can only revoke invites you created".into(),
                ));
            }
        }
        if consumed_time.is_some() {
            return Err(Error::FailedPrecondition(
                "invite has already been consumed".into(),
            ));
        }
        conn.execute(
            "DELETE FROM auth_verification_tokens WHERE id = ?1 AND kind = 'user_invite'",
            params![id],
        )?;
        log_event_conn(&conn, actor, "auth.user_invite.revoke", id)?;
        Ok(())
    }

    /// Requests a password reset for `email`. Returns `Ok(None)` if no live user exists
    /// so the HTTP handler can return a uniform `200` without enumerating accounts.
    pub fn request_password_reset(&self, email: &str) -> Result<Option<VerificationTokenResult>> {
        let Ok(norm) = normalize_email(email) else {
            return Ok(None);
        };
        let Some(user) = self.find_user_by_email(&norm)? else {
            return Ok(None);
        };
        if user
            .data
            .get("disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Ok(None);
        }
        let user_path_str = user.path();
        let tok = self.create_verification_token(
            "password_reset",
            Some(&user_path_str),
            Some(&norm),
            PASSWORD_RESET_TTL_SECONDS,
            &user_path_str,
        )?;
        Ok(Some(tok))
    }

    /// Consumes a one-time `password_reset` token, updates the Argon2id hash, and revokes
    /// all active sessions for that principal.
    pub fn confirm_password_reset(&self, raw_token: &str, new_password: &str) -> Result<String> {
        let min_len = self.auth_settings()?.password_min_length;
        validate_password_length(new_password, min_len)?;
        let hash = hash_password(new_password)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let row: Option<(String, Option<String>, String, Option<String>)> = tx
            .query_row(
                "SELECT id, principal, expire_time, consumed_time
                 FROM auth_verification_tokens
                 WHERE token_hash = ?1 AND kind = 'password_reset'",
                params![hash_secret(raw_token.trim())],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let (id, principal_opt, expire_time, consumed) = row
            .ok_or_else(|| Error::Unauthenticated("reset token is invalid or expired".into()))?;
        let principal = principal_opt
            .ok_or_else(|| Error::Unauthenticated("reset token is invalid or expired".into()))?;
        if consumed.is_some() || expire_time <= timefmt::now() {
            return Err(Error::Unauthenticated(
                "reset token is invalid or expired".into(),
            ));
        }
        set_password_conn(&tx, &principal, &hash)?;
        revoke_sessions_conn(&tx, &principal, None)?;
        tx.execute(
            "UPDATE auth_verification_tokens SET consumed_time = ?2 WHERE id = ?1",
            params![id, timefmt::now()],
        )?;
        log_event_conn(&tx, &principal, "auth.password_reset.confirm", &principal)?;
        tx.commit()?;
        Ok(principal)
    }

    /// Revokes all active sessions for `principal_path` (immediately terminating live SSE/MCP streams).
    pub fn revoke_principal_sessions(&self, principal_path: &str, actor: &str) -> Result<usize> {
        let conn = self.conn();
        let n = revoke_sessions_conn(&conn, principal_path, None)?;
        log_event_conn(&conn, actor, "auth.sessions.revoke", principal_path)?;
        Ok(n)
    }

    /// Issues a short-lived, audited impersonation session token for `users/{user_id}`.
    pub fn impersonate_user(
        &self,
        user_id: &str,
        ttl_secs: Option<i64>,
        actor: &str,
    ) -> Result<(Resource, IssuedToken)> {
        let clean = user_id.strip_prefix("users/").unwrap_or(user_id);
        let user = self.get("users", clean)?;
        if user.delete_time.is_some() {
            return Err(Error::NotFound(format!("users/{clean} not found")));
        }
        if user
            .data
            .get("disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err(Error::FailedPrecondition(
                "cannot impersonate a disabled user".into(),
            ));
        }
        let ttl = ttl_secs
            .unwrap_or(DEFAULT_IMPERSONATION_TTL_SECONDS)
            .clamp(60, MAX_IMPERSONATION_TTL_SECONDS);
        let conn = self.conn();
        let user_path_str = user.path();
        let token = issue_kind(&conn, "impersonation", &user_path_str, Some(ttl))?;
        log_event_conn(&conn, actor, "user.impersonate", &user_path_str)?;
        Ok((user, token))
    }

    /// True when `principal_path` currently has a password credential set.
    pub fn has_password(&self, principal_path: &str) -> Result<bool> {
        Ok(password_hash_conn(&self.conn(), principal_path)?.is_some())
    }
}


#[cfg(test)]
mod invite_tests {
    use super::*;

    #[test]
    fn user_invite_assigns_initial_groups_and_supports_list_and_revoke() {
        let store = Store::open_in_memory().expect("open store");
        store
            .update_auth_settings(
                AuthSettingsPatch {
                    signup_mode: Some(SignupMode::InviteOnly),
                    ..Default::default()
                },
                "superusers/admin",
            )
            .unwrap();
        store
            .create_group(crate::groups::CreateGroupInput {
                id: "grace-role-member".into(),
                display_name: "Grace Member".into(),
                description: String::new(),
            })
            .unwrap();

        let inv = store
            .create_user_invite(
                Some("jordan@example.com"),
                &["groups/grace-role-member".to_string()],
                3600,
                "users/sarah",
            )
            .unwrap();
        assert_eq!(inv.groups, vec!["groups/grace-role-member".to_string()]);

        let inv2 = store
            .create_user_invite(
                Some("other@example.com"),
                &["groups/grace-role-member".to_string()],
                3600,
                "users/sarah",
            )
            .unwrap();

        let listed = store.list_user_invites(Some("users/sarah")).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].status, "pending");

        // Revoke second invite — redemption must now fail
        store
            .revoke_user_invite(&inv2.id, "users/sarah", Some("users/sarah"))
            .unwrap();
        assert!(store
            .sign_up_user(
                "other@example.com",
                "password123",
                Some("Other"),
                Some(&inv2.token),
            )
            .is_err());

        // Redeem first invite — user immediately belongs to groups/grace-role-member
        let (user, _tok) = store
            .sign_up_user(
                "jordan@example.com",
                "password123",
                Some("Jordan Smith"),
                Some(&inv.token),
            )
            .unwrap();
        let groups = store.resolve_groups(&user.path()).unwrap();
        assert!(groups.contains(&"groups/grace-role-member".to_string()));

        let after_list = store.list_user_invites(Some("users/sarah")).unwrap();
        assert_eq!(after_list.len(), 1);
        assert_eq!(after_list[0].status, "accepted");
        assert_eq!(after_list[0].principal.as_deref(), Some(user.path().as_str()));
    }
}

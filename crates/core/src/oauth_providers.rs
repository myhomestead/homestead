//! External OAuth2 / OIDC identity providers for Homestead `users`.
//!
//! - Supports built-in presets (`google`, `github`) and generic `oidc` providers.
//! - Strictly for end-users (`users/{id}`): NEVER authenticates or elevates to `superusers/{id}`.
//! - Enforces PKCE S256 + single-use `state` CSRF protection, verified-email auto-linking
//!   (never merges unverified emails into existing password accounts), `signup_mode` checks,
//!   and last-auth-method protection on unlink.

use base64::Engine;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::{hash_secret, issue_kind, IssuedToken, SESSION_SECONDS};
use crate::auth_v2::{
    ensure_auth_settings_conn, find_user_id_by_email_conn, log_event_conn, normalize_email,
    SignupMode,
};
use crate::store::{create_on_tx, get_row, Resource, Store};
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS auth_oauth_providers (
    id            TEXT PRIMARY KEY,
    kind          TEXT NOT NULL,
    display_name  TEXT NOT NULL,
    client_id     TEXT NOT NULL,
    client_secret TEXT NOT NULL DEFAULT '',
    auth_url      TEXT NOT NULL,
    token_url     TEXT NOT NULL,
    userinfo_url  TEXT NOT NULL,
    scopes        TEXT NOT NULL DEFAULT '[]',
    enabled       INTEGER NOT NULL DEFAULT 1,
    create_time   TEXT NOT NULL,
    update_time   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS auth_oauth_identities (
    id               TEXT PRIMARY KEY,
    provider_id      TEXT NOT NULL,
    provider_user_id TEXT NOT NULL,
    user_id          TEXT NOT NULL,
    email            TEXT,
    display_name     TEXT,
    avatar           TEXT,
    create_time      TEXT NOT NULL,
    update_time      TEXT NOT NULL,
    UNIQUE (provider_id, provider_user_id)
);
CREATE INDEX IF NOT EXISTS auth_oauth_ident_by_user ON auth_oauth_identities (user_id);

CREATE TABLE IF NOT EXISTS auth_oauth_states (
    state         TEXT PRIMARY KEY,
    provider_id   TEXT NOT NULL,
    code_verifier TEXT NOT NULL,
    redirect_to   TEXT,
    link_user_id  TEXT,
    invite_token  TEXT,
    create_time   TEXT NOT NULL,
    expire_time   TEXT NOT NULL
);
"#;

const OAUTH_STATE_TTL_SECONDS: i64 = 10 * 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OAuthProviderPublic {
    pub id: String,
    pub kind: String,
    pub display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OAuthProviderConfig {
    pub id: String,
    pub kind: String,
    pub display_name: String,
    pub client_id: String,
    /// Never serialize the raw secret back over HTTP; expose `has_client_secret` instead.
    #[serde(skip_serializing)]
    pub client_secret: String,
    pub has_client_secret: bool,
    pub auth_url: String,
    pub token_url: String,
    pub userinfo_url: String,
    pub scopes: Vec<String>,
    pub enabled: bool,
    pub create_time: String,
    pub update_time: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpsertOAuthProviderInput {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub display_name: Option<String>,
    pub client_id: String,
    #[serde(default)]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub auth_url: Option<String>,
    #[serde(default)]
    pub token_url: Option<String>,
    #[serde(default)]
    pub userinfo_url: Option<String>,
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OAuthIdentity {
    pub id: String,
    pub provider_id: String,
    pub provider_user_id: String,
    pub user_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    pub create_time: String,
    pub update_time: String,
}

#[derive(Debug, Clone)]
pub struct StartedOAuthFlow {
    pub provider_id: String,
    pub state: String,
    pub authorization_url: String,
}

#[derive(Debug, Clone)]
pub struct ConsumedOAuthState {
    pub provider: OAuthProviderConfig,
    pub code_verifier: String,
    pub redirect_to: Option<String>,
    pub link_user_id: Option<String>,
    pub invite_token: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ExternalUserProfile {
    pub provider_user_id: String,
    pub email: Option<String>,
    pub email_verified: bool,
    pub display_name: Option<String>,
    pub avatar: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CompletedOAuthLogin {
    pub user: Resource,
    pub token: IssuedToken,
    pub provider_id: String,
    pub created: bool,
    pub linked: bool,
}

fn validate_provider_id(raw: &str) -> Result<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    ids::validate(&trimmed).map_err(|_| {
        Error::invalid(format!(
            "provider id \"{raw}\" must be 1-63 lowercase letters, digits, or hyphens"
        ))
    })?;
    Ok(trimmed)
}

fn validate_http_url(label: &str, raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err(Error::invalid(format!(
            "{label} must be an http:// or https:// URL"
        )));
    }
    Ok(trimmed.to_string())
}

fn row_to_provider(r: &rusqlite::Row<'_>) -> rusqlite::Result<OAuthProviderConfig> {
    let secret: String = r.get(4)?;
    let scopes_s: String = r.get(8)?;
    let enabled: i64 = r.get(9)?;
    Ok(OAuthProviderConfig {
        id: r.get(0)?,
        kind: r.get(1)?,
        display_name: r.get(2)?,
        client_id: r.get(3)?,
        has_client_secret: !secret.is_empty(),
        client_secret: secret,
        auth_url: r.get(5)?,
        token_url: r.get(6)?,
        userinfo_url: r.get(7)?,
        scopes: serde_json::from_str(&scopes_s).unwrap_or_default(),
        enabled: enabled != 0,
        create_time: r.get(10)?,
        update_time: r.get(11)?,
    })
}

fn row_to_identity(r: &rusqlite::Row<'_>) -> rusqlite::Result<OAuthIdentity> {
    let user_id: String = r.get(3)?;
    Ok(OAuthIdentity {
        id: r.get(0)?,
        provider_id: r.get(1)?,
        provider_user_id: r.get(2)?,
        user_path: format!("users/{user_id}"),
        email: r.get(4)?,
        display_name: r.get(5)?,
        avatar: r.get(6)?,
        create_time: r.get(7)?,
        update_time: r.get(8)?,
    })
}

fn pkce_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub(crate) fn public_oauth_providers_conn(conn: &Connection) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, display_name
         FROM auth_oauth_providers WHERE enabled = 1 ORDER BY id ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(json!({
            "id": r.get::<_, String>(0)?,
            "kind": r.get::<_, String>(1)?,
            "display_name": r.get::<_, String>(2)?,
        }))
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

fn get_provider_conn(conn: &Connection, id: &str) -> Result<OAuthProviderConfig> {
    conn.query_row(
        "SELECT id, kind, display_name, client_id, client_secret,
                auth_url, token_url, userinfo_url, scopes, enabled, create_time, update_time
         FROM auth_oauth_providers WHERE id = ?1",
        params![id],
        row_to_provider,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("OAuth provider \"{id}\" not found")))
}

impl Store {
    /// Lists all configured external OAuth2/OIDC providers (secrets omitted).
    pub fn list_oauth_providers(&self) -> Result<Vec<OAuthProviderConfig>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, kind, display_name, client_id, client_secret,
                    auth_url, token_url, userinfo_url, scopes, enabled, create_time, update_time
             FROM auth_oauth_providers ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], row_to_provider)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn get_oauth_provider(&self, id: &str) -> Result<OAuthProviderConfig> {
        let clean = validate_provider_id(id)?;
        get_provider_conn(&self.conn(), &clean)
    }

    /// Creates or updates an external OAuth2/OIDC provider configuration.
    pub fn upsert_oauth_provider(
        &self,
        input: UpsertOAuthProviderInput,
        actor: &str,
    ) -> Result<OAuthProviderConfig> {
        let id = validate_provider_id(&input.id)?;
        let kind = input.kind.trim().to_ascii_lowercase();
        if !matches!(kind.as_str(), "google" | "github" | "oidc") {
            return Err(Error::invalid(
                "kind must be \"google\", \"github\", or \"oidc\"",
            ));
        }
        let client_id = input.client_id.trim().to_string();
        if client_id.is_empty() {
            return Err(Error::invalid("client_id is required"));
        }

        let (def_name, def_auth, def_token, def_userinfo, def_scopes): (
            &str,
            Option<&str>,
            Option<&str>,
            Option<&str>,
            Vec<String>,
        ) = match kind.as_str() {
            "google" => (
                "Google",
                Some("https://accounts.google.com/o/oauth2/v2/auth"),
                Some("https://oauth2.googleapis.com/token"),
                Some("https://openidconnect.googleapis.com/v1/userinfo"),
                vec!["openid".into(), "email".into(), "profile".into()],
            ),
            "github" => (
                "GitHub",
                Some("https://github.com/login/oauth/authorize"),
                Some("https://github.com/login/oauth/access_token"),
                Some("https://api.github.com/user"),
                vec!["read:user".into(), "user:email".into()],
            ),
            _ => (
                id.as_str(),
                None,
                None,
                None,
                vec!["openid".into(), "email".into(), "profile".into()],
            ),
        };

        let conn = self.conn();
        let existing = get_provider_conn(&conn, &id).ok();

        let display_name = input
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| existing.as_ref().map(|e| e.display_name.clone()))
            .unwrap_or_else(|| def_name.to_string());

        let auth_url = validate_http_url(
            "auth_url",
            input
                .auth_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| existing.as_ref().map(|e| e.auth_url.as_str()))
                .or(def_auth)
                .ok_or_else(|| Error::invalid("auth_url is required for oidc providers"))?,
        )?;
        let token_url = validate_http_url(
            "token_url",
            input
                .token_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| existing.as_ref().map(|e| e.token_url.as_str()))
                .or(def_token)
                .ok_or_else(|| Error::invalid("token_url is required for oidc providers"))?,
        )?;
        let userinfo_url = validate_http_url(
            "userinfo_url",
            input
                .userinfo_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| existing.as_ref().map(|e| e.userinfo_url.as_str()))
                .or(def_userinfo)
                .ok_or_else(|| Error::invalid("userinfo_url is required for oidc providers"))?,
        )?;
        let scopes = input
            .scopes
            .filter(|s| !s.is_empty())
            .or_else(|| existing.as_ref().map(|e| e.scopes.clone()))
            .unwrap_or(def_scopes);
        let client_secret = match input.client_secret {
            Some(s) if !s.is_empty() => s,
            _ => existing
                .as_ref()
                .map(|e| e.client_secret.clone())
                .unwrap_or_default(),
        };
        let enabled = input
            .enabled
            .or_else(|| existing.as_ref().map(|e| e.enabled))
            .unwrap_or(true);
        let now = timefmt::now();
        let scopes_json =
            serde_json::to_string(&scopes).map_err(|e| Error::Internal(e.to_string()))?;

        conn.execute(
            "INSERT INTO auth_oauth_providers
             (id, kind, display_name, client_id, client_secret, auth_url, token_url, userinfo_url, scopes, enabled, create_time, update_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)
             ON CONFLICT (id) DO UPDATE SET
               kind = excluded.kind,
               display_name = excluded.display_name,
               client_id = excluded.client_id,
               client_secret = excluded.client_secret,
               auth_url = excluded.auth_url,
               token_url = excluded.token_url,
               userinfo_url = excluded.userinfo_url,
               scopes = excluded.scopes,
               enabled = excluded.enabled,
               update_time = excluded.update_time",
            params![
                id,
                kind,
                display_name,
                client_id,
                client_secret,
                auth_url,
                token_url,
                userinfo_url,
                scopes_json,
                if enabled { 1 } else { 0 },
                now
            ],
        )?;
        log_event_conn(
            &conn,
            actor,
            "auth.oauth_provider.upsert",
            &format!("auth/oauth/providers/{id}"),
        )?;
        get_provider_conn(&conn, &id)
    }

    pub fn delete_oauth_provider(&self, id: &str, actor: &str) -> Result<()> {
        let clean = validate_provider_id(id)?;
        let conn = self.conn();
        let changed = conn.execute(
            "DELETE FROM auth_oauth_providers WHERE id = ?1",
            params![clean],
        )?;
        if changed == 0 {
            return Err(Error::NotFound(format!("OAuth provider \"{clean}\" not found")));
        }
        conn.execute(
            "DELETE FROM auth_oauth_states WHERE provider_id = ?1",
            params![clean],
        )?;
        log_event_conn(
            &conn,
            actor,
            "auth.oauth_provider.delete",
            &format!("auth/oauth/providers/{clean}"),
        )?;
        Ok(())
    }

    /// Starts an external OAuth2/OIDC login or account-link flow, generating PKCE S256
    /// and persisting a 10-minute single-use CSRF `state`.
    pub fn start_oauth_login(
        &self,
        provider_id: &str,
        callback_url: &str,
        redirect_to: Option<&str>,
        link_user_id: Option<&str>,
        invite_token: Option<&str>,
    ) -> Result<StartedOAuthFlow> {
        let clean = validate_provider_id(provider_id)?;
        let conn = self.conn();
        let provider = get_provider_conn(&conn, &clean)?;
        if !provider.enabled {
            return Err(Error::FailedPrecondition(format!(
                "OAuth provider \"{clean}\" is disabled"
            )));
        }
        let state = format!("hbs_{}", ids::random(32));
        let verifier = ids::random(48);
        let challenge = pkce_s256(&verifier);
        let now = timefmt::now();
        let expire = timefmt::after(OAUTH_STATE_TTL_SECONDS);

        // Opportunistically prune expired states.
        let _ = conn.execute(
            "DELETE FROM auth_oauth_states WHERE expire_time <= ?1",
            params![now],
        );
        conn.execute(
            "INSERT INTO auth_oauth_states
             (state, provider_id, code_verifier, redirect_to, link_user_id, invite_token, create_time, expire_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                state,
                provider.id,
                verifier,
                redirect_to,
                link_user_id,
                invite_token,
                now,
                expire
            ],
        )?;

        let sep = if provider.auth_url.contains('?') { '&' } else { '?' };
        let scope_str = provider.scopes.join(" ");
        let authorization_url = format!(
            "{}{sep}response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256",
            provider.auth_url,
            url_encode(&provider.client_id),
            url_encode(callback_url),
            url_encode(&scope_str),
            url_encode(&state),
            url_encode(&challenge),
        );

        Ok(StartedOAuthFlow {
            provider_id: provider.id,
            state,
            authorization_url,
        })
    }

    /// Atomically consumes a single-use OAuth2 `state` token on callback.
    pub fn consume_oauth_state(
        &self,
        provider_id: &str,
        state: &str,
    ) -> Result<ConsumedOAuthState> {
        let clean = validate_provider_id(provider_id)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        #[allow(clippy::type_complexity)]
        let row: Option<(String, String, Option<String>, Option<String>, Option<String>, String)> =
            tx.query_row(
                "SELECT provider_id, code_verifier, redirect_to, link_user_id, invite_token, expire_time
                 FROM auth_oauth_states WHERE state = ?1",
                params![state],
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
        let (stored_provider, code_verifier, redirect_to, link_user_id, invite_token, expire_time) =
            row.ok_or_else(|| Error::Unauthenticated("OAuth state is invalid or expired".into()))?;
        tx.execute("DELETE FROM auth_oauth_states WHERE state = ?1", params![state])?;
        if stored_provider != clean || expire_time <= timefmt::now() {
            tx.commit()?;
            return Err(Error::Unauthenticated(
                "OAuth state is invalid or expired".into(),
            ));
        }
        let provider = get_provider_conn(&tx, &clean)?;
        if !provider.enabled {
            tx.commit()?;
            return Err(Error::FailedPrecondition(format!(
                "OAuth provider \"{clean}\" is disabled"
            )));
        }
        tx.commit()?;
        Ok(ConsumedOAuthState {
            provider,
            code_verifier,
            redirect_to,
            link_user_id,
            invite_token,
        })
    }

    /// Completes an external OAuth2/OIDC callback by resolving or creating a `users/{id}` account
    /// (enforcing `signup_mode`, verified-email auto-linking, and disabled-user checks) and issuing
    /// a revocable `user_session` token.
    pub fn complete_oauth_login(
        &self,
        provider_id: &str,
        profile: ExternalUserProfile,
        link_user_id: Option<&str>,
        invite_token: Option<&str>,
    ) -> Result<CompletedOAuthLogin> {
        let clean_provider = validate_provider_id(provider_id)?;
        let ext_id = profile.provider_user_id.trim();
        if ext_id.is_empty() {
            return Err(Error::invalid(
                "OAuth provider did not return a user identifier",
            ));
        }
        let norm_email = match profile.email.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(e) => Some(normalize_email(e)?),
            None => None,
        };
        let now = timefmt::now();
        let mut conn = self.conn();
        let tx = conn.transaction()?;

        // 1. Existing linked identity?
        let existing_ident: Option<(String, String)> = tx
            .query_row(
                "SELECT id, user_id FROM auth_oauth_identities
                 WHERE provider_id = ?1 AND provider_user_id = ?2",
                params![clean_provider, ext_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        if let Some((ident_id, existing_uid)) = existing_ident {
            if let Some(target_uid) = link_user_id {
                if target_uid != existing_uid {
                    return Err(Error::AlreadyExists(
                        "this external account is already linked to a different user".into(),
                    ));
                }
            }
            let user = get_row(&tx, "users", &existing_uid)?;
            if user.delete_time.is_some()
                || user
                    .data
                    .get("disabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                return Err(Error::PermissionDenied("this account is disabled".into()));
            }
            tx.execute(
                "UPDATE auth_oauth_identities
                 SET email = COALESCE(?2, email),
                     display_name = COALESCE(?3, display_name),
                     avatar = COALESCE(?4, avatar),
                     update_time = ?5
                 WHERE id = ?1",
                params![
                    ident_id,
                    norm_email,
                    profile.display_name,
                    profile.avatar,
                    now
                ],
            )?;
            let user_path = user.path();
            let token = issue_kind(&tx, "user_session", &user_path, Some(SESSION_SECONDS))?;
            log_event_conn(
                &tx,
                &user_path,
                &format!("user.oauth_signin.{clean_provider}"),
                &user_path,
            )?;
            tx.commit()?;
            return Ok(CompletedOAuthLogin {
                user,
                token,
                provider_id: clean_provider,
                created: false,
                linked: false,
            });
        }

        // 2. Explicit link to an already signed-in `users/{id}`?
        if let Some(target_uid) = link_user_id {
            let user = get_row(&tx, "users", target_uid)?;
            if user.delete_time.is_some()
                || user
                    .data
                    .get("disabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                return Err(Error::PermissionDenied("this account is disabled".into()));
            }
            let ident_id = ids::generate("oi");
            tx.execute(
                "INSERT INTO auth_oauth_identities
                 (id, provider_id, provider_user_id, user_id, email, display_name, avatar, create_time, update_time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                params![
                    ident_id,
                    clean_provider,
                    ext_id,
                    target_uid,
                    norm_email,
                    profile.display_name,
                    profile.avatar,
                    now
                ],
            )?;
            let user_path = user.path();
            let token = issue_kind(&tx, "user_session", &user_path, Some(SESSION_SECONDS))?;
            log_event_conn(
                &tx,
                &user_path,
                &format!("user.oauth_link.{clean_provider}"),
                &user_path,
            )?;
            tx.commit()?;
            return Ok(CompletedOAuthLogin {
                user,
                token,
                provider_id: clean_provider,
                created: false,
                linked: true,
            });
        }

        // 3. Existing user with matching email? Only auto-link when the IdP asserts `email_verified == true`!
        if let Some(ref email) = norm_email {
            if let Some(existing_uid) = find_user_id_by_email_conn(&tx, email)? {
                if !profile.email_verified {
                    return Err(Error::AlreadyExists(
                        "an account with this email already exists; sign in and link this provider from your account settings".into(),
                    ));
                }
                let user = get_row(&tx, "users", &existing_uid)?;
                if user.delete_time.is_some()
                    || user
                        .data
                        .get("disabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                {
                    return Err(Error::PermissionDenied("this account is disabled".into()));
                }
                let ident_id = ids::generate("oi");
                tx.execute(
                    "INSERT INTO auth_oauth_identities
                     (id, provider_id, provider_user_id, user_id, email, display_name, avatar, create_time, update_time)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                    params![
                        ident_id,
                        clean_provider,
                        ext_id,
                        existing_uid,
                        norm_email,
                        profile.display_name,
                        profile.avatar,
                        now
                    ],
                )?;
                let user_path = user.path();
                let token = issue_kind(&tx, "user_session", &user_path, Some(SESSION_SECONDS))?;
                log_event_conn(
                    &tx,
                    &user_path,
                    &format!("user.oauth_autolink.{clean_provider}"),
                    &user_path,
                )?;
                tx.commit()?;
                return Ok(CompletedOAuthLogin {
                    user,
                    token,
                    provider_id: clean_provider,
                    created: false,
                    linked: true,
                });
            }
        }

        // 4. New user registration — enforce `signup_mode`!
        let settings = ensure_auth_settings_conn(&tx)?;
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
                if consumed.is_some() || expire_time <= now {
                    return Err(Error::PermissionDenied(
                        "invite token is invalid or expired".into(),
                    ));
                }
                if let Some(expected) = bound_email.as_deref().filter(|s| !s.is_empty()) {
                    let matches_email = norm_email
                        .as_deref()
                        .is_some_and(|e| e.eq_ignore_ascii_case(expected));
                    if !matches_email {
                        return Err(Error::PermissionDenied(
                            "invite token is bound to a different email address".into(),
                        ));
                    }
                }
                let groups: Vec<String> = serde_json::from_str(&groups_json).unwrap_or_default();
                let metadata = crate::auth_v2::parse_invite_metadata(&metadata_json);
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

        let user_id = ids::generate("us");
        let user_path = format!("users/{user_id}");
        let display_name = profile
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                norm_email
                    .as_deref()
                    .and_then(|e| e.split('@').next())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| format!("{clean_provider} user"));
        let mut body = json!({
            "display_name": display_name,
            "email_verified": profile.email_verified && norm_email.is_some(),
            "disabled": false,
            "owner": user_path,
        });
        if let Some(ref em) = norm_email {
            body["email"] = Value::String(em.clone());
        }
        if let Some(av) = profile.avatar.as_deref().filter(|s| !s.is_empty()) {
            body["avatar"] = Value::String(av.to_string());
        }

        let user = create_on_tx(&tx, "users", Some(&user_id), body, &user_path, None)?;
        let ident_id = ids::generate("oi");
        tx.execute(
            "INSERT INTO auth_oauth_identities
             (id, provider_id, provider_user_id, user_id, email, display_name, avatar, create_time, update_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![
                ident_id,
                clean_provider,
                ext_id,
                user_id,
                norm_email,
                profile.display_name,
                profile.avatar,
                now
            ],
        )?;
        if let Some(ref inv_id) = invite_id {
            tx.execute(
                "UPDATE auth_verification_tokens SET consumed_time = ?2, principal = ?3 WHERE id = ?1",
                params![inv_id, now, user_path],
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
                    params![gid, user_path, now],
                )?;
                added_groups = true;
            }
        }
        let resolved_groups = if added_groups {
            crate::groups::resolve_groups_conn(&tx, &user_path).unwrap_or_default()
        } else {
            Vec::new()
        };
        let actor_ctx = crate::policy::ActorContext::from_principal(
            &crate::auth::Principal::User {
                id: user_id.clone(),
                email: norm_email.clone(),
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
        let mut changed_fields = vec![
            "display_name".into(),
            "email_verified".into(),
            "disabled".into(),
            "owner".into(),
        ];
        if norm_email.is_some() {
            changed_fields.push("email".into());
        }
        if profile.avatar.as_deref().is_some_and(|s| !s.is_empty()) {
            changed_fields.push("avatar".into());
        }
        let mut outbox_ctx =
            crate::hooks::OutboxEventContext::from_actor(actor_ctx, changed_fields);
        if let Some(extra) = extra_payload {
            outbox_ctx = outbox_ctx.with_extra_payload(extra);
        }
        let enqueued = crate::hooks::enqueue_after_hooks_on_tx(
            &tx,
            "users",
            crate::hooks::HookEvent::AfterCreate,
            &user,
            None,
            &outbox_ctx,
        )?;
        let token = issue_kind(&tx, "user_session", &user_path, Some(SESSION_SECONDS))?;
        log_event_conn(
            &tx,
            &user_path,
            &format!("user.oauth_signup.{clean_provider}"),
            &user_path,
        )?;
        tx.commit()?;
        drop(conn);
        if added_groups {
            self.invalidate_group_cache();
        }
        self.notify_latest_change();
        self.notify_outbox_invocations(&enqueued);
        Ok(CompletedOAuthLogin {
            user,
            token,
            provider_id: clean_provider,
            created: true,
            linked: true,
        })
    }

    /// Lists all external OAuth identities linked to `users/{user_id}`.
    pub fn list_user_oauth_identities(&self, user_id: &str) -> Result<Vec<OAuthIdentity>> {
        let clean = user_id.strip_prefix("users/").unwrap_or(user_id);
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, provider_id, provider_user_id, user_id, email, display_name, avatar, create_time, update_time
             FROM auth_oauth_identities WHERE user_id = ?1 ORDER BY create_time ASC",
        )?;
        let rows = stmt.query_map(params![clean], row_to_identity)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Unlinks an OAuth identity from `users/{user_id}`, refusing to remove the user's
    /// last remaining sign-in method (no password, no passkeys, and no other OAuth identity).
    pub fn unlink_oauth_identity(&self, user_id: &str, identity_id: &str, actor: &str) -> Result<()> {
        let clean_uid = user_id.strip_prefix("users/").unwrap_or(user_id);
        let user_path = format!("users/{clean_uid}");
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM auth_oauth_identities WHERE id = ?1 AND user_id = ?2)",
            params![identity_id, clean_uid],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(Error::NotFound(format!(
                "OAuth identity \"{identity_id}\" not found"
            )));
        }
        let other_identities: i64 = tx.query_row(
            "SELECT COUNT(*) FROM auth_oauth_identities WHERE user_id = ?1 AND id != ?2",
            params![clean_uid, identity_id],
            |r| r.get(0),
        )?;
        let has_pw: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM auth_passwords WHERE principal = ?1)",
            params![user_path],
            |r| r.get(0),
        )?;
        let has_passkey: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM passkeys WHERE person = ?1)",
            params![user_path],
            |r| r.get(0),
        )?;
        if other_identities == 0 && !has_pw && !has_passkey {
            return Err(Error::FailedPrecondition(
                "cannot unlink your last sign-in method; set a password or link another provider first".into(),
            ));
        }
        tx.execute(
            "DELETE FROM auth_oauth_identities WHERE id = ?1 AND user_id = ?2",
            params![identity_id, clean_uid],
        )?;
        log_event_conn(
            &tx,
            actor,
            "user.oauth_unlink",
            &format!("auth/identities/{identity_id}"),
        )?;
        tx.commit()?;
        Ok(())
    }
}

//! OAuth 2.0 Device Authorization Grant (RFC 8628) for headless CLI & background agents.
//!
//! Flow:
//! 1. Agent calls `POST /oauth/device/authorize` with `client_id`, optional `client_name`,
//!    `scope` (space/comma-separated Homebase scopes), and optional `ttl_seconds`.
//! 2. Server returns `{ device_code, user_code, verification_uri, verification_uri_complete,
//!    expires_in, interval }`.
//! 3. Human opens `verification_uri` in the Console, reviews/narrows the scopes, sets TTL and
//!    optional CEL attenuation constraint, and clicks Approve (`POST /v1/device-authorizations/{code}:approve`).
//! 4. Agent polls `POST /oauth/token` with `grant_type=urn:ietf:params:oauth:grant-type:device_code`,
//!    `device_code`, and `client_id` until it receives a scoped, attenuated `is_agent = true` token.

use rand::Rng;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::access::RecordVerb;
use crate::auth::{hash_secret, issue_with_constraints, scope_is_covered_by, validate_scopes, Principal, Role};
use crate::auth_v2::log_event_conn;
use crate::oauth::OAuthError;
use crate::policy::validate_policy_expr;
use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub const DEVICE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";
const DEVICE_CODE_TTL_SECONDS: i64 = 10 * 60;
const DEFAULT_TOKEN_TTL_SECONDS: i64 = 3600;
const MAX_TOKEN_TTL_SECONDS: i64 = 30 * 24 * 3600;
const POLL_INTERVAL_SECONDS: i64 = 2;
const USER_CODE_ALPHABET: &[u8] = b"BCDFGHJKLMNPQRSTVWXYZ23456789";

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS oauth_device_authorizations (
    id                TEXT PRIMARY KEY,
    device_code_hash  TEXT NOT NULL UNIQUE,
    user_code         TEXT NOT NULL UNIQUE,
    client_id         TEXT NOT NULL,
    client_name       TEXT NOT NULL,
    requested_scopes  TEXT NOT NULL,
    requested_ttl     INTEGER NOT NULL,
    status            TEXT NOT NULL,
    approved_by       TEXT,
    approved_scopes   TEXT,
    approved_cel      TEXT,
    approved_ttl      INTEGER,
    issued_app_id     TEXT,
    issued_token      TEXT,
    issued_expire     TEXT,
    create_time       TEXT NOT NULL,
    expire_time       TEXT NOT NULL,
    last_poll_time    TEXT
);
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceAuthorizationStart {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: String,
    pub expires_in: i64,
    pub interval: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceAuthorizationInfo {
    pub id: String,
    pub user_code: String,
    pub client_id: String,
    pub client_name: String,
    pub requested_scopes: Vec<String>,
    pub requested_ttl_seconds: i64,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_scopes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_cel: Option<String>,
    pub create_time: String,
    pub expire_time: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ApproveDeviceInput {
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
    #[serde(default)]
    pub ttl_seconds: Option<i64>,
    #[serde(default)]
    pub cel_constraint: Option<String>,
}

fn generate_user_code() -> String {
    let mut rng = rand::thread_rng();
    let mut part = || -> String {
        (0..4)
            .map(|_| USER_CODE_ALPHABET[rng.gen_range(0..USER_CODE_ALPHABET.len())] as char)
            .collect()
    };
    format!("{}-{}", part(), part())
}

pub fn normalize_user_code(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if clean.len() == 8 {
        format!("{}-{}", &clean[..4], &clean[4..])
    } else {
        raw.trim().to_ascii_uppercase()
    }
}

pub fn parse_scope_list(raw: Option<&str>) -> Vec<String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return vec!["*:read".into()];
    };
    let mut out: Vec<String> = s
        .split(|c: char| c.is_whitespace() || c == ',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    if out.is_empty() {
        out.push("*:read".into());
    }
    out.sort();
    out.dedup();
    out
}

fn approver_scope_ceiling(who: &Principal) -> Result<Vec<String>> {
    match who {
        Principal::Superuser { .. }
        | Principal::Person {
            role: Role::Admin, ..
        } => Ok(vec![
            "*:write".into(),
            "blobs:write".into(),
            "schema:write".into(),
            "grants:manage".into(),
            "groups:write".into(),
            "invites:create_guest".into(),
            "ai:use".into(),
            "ai:vision".into(),
        ]),
        Principal::User { .. }
        | Principal::Person {
            role: Role::Member, ..
        } => Ok(vec![
            "*:write".into(),
            "blobs:write".into(),
            "schema:read".into(),
            "groups:read".into(),
        ]),
        _ => Err(Error::PermissionDenied(
            "only signed-in humans can approve device authorizations".into(),
        )),
    }
}

impl Store {
    /// Starts an RFC 8628 Device Authorization request (`POST /oauth/device/authorize`).
    pub fn start_device_authorization(
        &self,
        issuer: &str,
        client_id: &str,
        client_name: Option<&str>,
        scopes: Vec<String>,
        ttl_seconds: Option<i64>,
    ) -> Result<DeviceAuthorizationStart> {
        let cid = client_id.trim();
        if cid.is_empty() || cid.len() > 80 {
            return Err(Error::invalid("client_id must be 1-80 characters"));
        }
        let scopes = if scopes.is_empty() {
            vec!["*:read".into()]
        } else {
            scopes
        };
        validate_scopes(&scopes)?;
        let ttl = ttl_seconds
            .unwrap_or(DEFAULT_TOKEN_TTL_SECONDS)
            .clamp(60, MAX_TOKEN_TTL_SECONDS);
        let name = client_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(cid)
            .chars()
            .take(80)
            .collect::<String>();

        let id = ids::generate("da");
        let device_code = format!("hbd_{}", ids::random(36));
        let user_code = generate_user_code();
        let now = timefmt::now();
        let expire = timefmt::after(DEVICE_CODE_TTL_SECONDS);
        let scopes_json =
            serde_json::to_string(&scopes).map_err(|e| Error::Internal(e.to_string()))?;

        let conn = self.conn();
        let _ = conn.execute(
            "DELETE FROM oauth_device_authorizations WHERE expire_time <= ?1 AND status != 'consumed'",
            params![now],
        );
        conn.execute(
            "INSERT INTO oauth_device_authorizations
             (id, device_code_hash, user_code, client_id, client_name, requested_scopes, requested_ttl,
              status, create_time, expire_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8, ?9)",
            params![
                id,
                hash_secret(&device_code),
                user_code,
                cid,
                name,
                scopes_json,
                ttl,
                now,
                expire
            ],
        )?;

        let base = issuer.trim_end_matches('/');
        let verification_uri = format!("{base}/#/device");
        let verification_uri_complete = format!("{base}/#/device?user_code={user_code}");
        Ok(DeviceAuthorizationStart {
            device_code,
            user_code,
            verification_uri,
            verification_uri_complete,
            expires_in: DEVICE_CODE_TTL_SECONDS,
            interval: POLL_INTERVAL_SECONDS,
        })
    }

    /// Reads a device authorization request by `user_code` for the Console approval screen.
    pub fn get_device_authorization_by_user_code(
        &self,
        raw_user_code: &str,
    ) -> Result<DeviceAuthorizationInfo> {
        let code = normalize_user_code(raw_user_code);
        let conn = self.conn();
        #[allow(clippy::type_complexity)]
        let row: Option<(
            String,
            String,
            String,
            String,
            String,
            i64,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            String,
            String,
        )> = conn
            .query_row(
                "SELECT id, user_code, client_id, client_name, requested_scopes, requested_ttl,
                        status, approved_by, approved_scopes, approved_cel, create_time, expire_time
                 FROM oauth_device_authorizations WHERE user_code = ?1",
                params![code],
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
                        r.get(8)?,
                        r.get(9)?,
                        r.get(10)?,
                        r.get(11)?,
                    ))
                },
            )
            .optional()?;
        let (
            id,
            user_code,
            client_id,
            client_name,
            req_scopes_s,
            requested_ttl_seconds,
            mut status,
            approved_by,
            app_scopes_s,
            approved_cel,
            create_time,
            expire_time,
        ) = row.ok_or_else(|| Error::NotFound(format!("device code \"{code}\" not found")))?;
        if status == "pending" && expire_time <= timefmt::now() {
            status = "expired".into();
        }
        Ok(DeviceAuthorizationInfo {
            id,
            user_code,
            client_id,
            client_name,
            requested_scopes: serde_json::from_str(&req_scopes_s).unwrap_or_default(),
            requested_ttl_seconds,
            status,
            approved_by,
            approved_scopes: app_scopes_s.and_then(|s| serde_json::from_str(&s).ok()),
            approved_cel,
            create_time,
            expire_time,
        })
    }

    /// Approves a pending device authorization as a signed-in human (`!is_agent`).
    ///
    /// Creates a dedicated `apps/{id}` entry with `client_kind = 'agent'` and mints a
    /// scoped, time-bounded, optionally CEL-attenuated token (never superuser god-mode!).
    pub fn approve_device_authorization(
        &self,
        who: &Principal,
        raw_user_code: &str,
        input: ApproveDeviceInput,
    ) -> Result<DeviceAuthorizationInfo> {
        let ceiling = approver_scope_ceiling(who)?;
        let code = normalize_user_code(raw_user_code);
        let now = timefmt::now();

        let cel = match input.cel_constraint.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(expr) => {
                validate_policy_expr(expr, RecordVerb::Read)?;
                Some(expr.to_string())
            }
            None => None,
        };

        let mut conn = self.conn();
        let tx = conn.transaction()?;
        #[allow(clippy::type_complexity)]
        let row: Option<(String, String, String, String, i64, String, String)> = tx
            .query_row(
                "SELECT id, client_id, client_name, requested_scopes, requested_ttl, status, expire_time
                 FROM oauth_device_authorizations WHERE user_code = ?1",
                params![code],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .optional()?;
        let (id, _client_id, client_name, req_scopes_s, req_ttl, status, expire_time) =
            row.ok_or_else(|| Error::NotFound(format!("device code \"{code}\" not found")))?;
        if status != "pending" {
            return Err(Error::FailedPrecondition(format!(
                "device authorization is already {status}"
            )));
        }
        if expire_time <= now {
            return Err(Error::FailedPrecondition("device code has expired".into()));
        }

        let requested: Vec<String> = serde_json::from_str(&req_scopes_s).unwrap_or_default();
        let approved_scopes = match input.scopes {
            Some(s) if !s.is_empty() => s,
            _ => requested,
        };
        validate_scopes(&approved_scopes)?;
        for s in &approved_scopes {
            if !scope_is_covered_by(s, &ceiling) {
                return Err(Error::PermissionDenied(format!(
                    "you cannot delegate scope \"{s}\""
                )));
            }
        }
        let ttl = input
            .ttl_seconds
            .unwrap_or(req_ttl)
            .clamp(60, MAX_TOKEN_TTL_SECONDS);

        // Create dedicated `client_kind = 'agent'` record in `apps` so `actor.is_agent == true` ALWAYS!
        let app_id = ids::generate("ag");
        let scopes_json =
            serde_json::to_string(&approved_scopes).map_err(|e| Error::Internal(e.to_string()))?;
        tx.execute(
            "INSERT INTO apps (id, display_name, scopes, extensions, client_kind, create_time)
             VALUES (?1, ?2, ?3, '[]', 'agent', ?4)",
            params![app_id, client_name, scopes_json, now],
        )?;

        // Bind to approving person if `Principal::Person`, or pure scoped agent if `Superuser`/`User`
        // (with optional automatic owner CEL guard if a regular `User` approved without a custom CEL!).
        let effective_cel = match (who, cel) {
            (Principal::User { id: uid, .. }, Some(custom)) => {
                Some(format!("(record.owner == \"users/{uid}\") && ({custom})"))
            }
            (Principal::User { id: uid, .. }, None) => {
                Some(format!("record.owner == \"users/{uid}\""))
            }
            (_, custom) => custom,
        };

        let token_principal = match who {
            Principal::Person { id: pid, .. } => format!("apps/{app_id}@{pid}"),
            _ => format!("apps/{app_id}"),
        };
        let issued = issue_with_constraints(
            &tx,
            "agent",
            &token_principal,
            Some(timefmt::after(ttl)),
            Some(&client_name),
            None,
            Some(approved_scopes.clone()),
            effective_cel.clone(),
        )?;

        tx.execute(
            "UPDATE oauth_device_authorizations
             SET status = 'approved',
                 approved_by = ?2,
                 approved_scopes = ?3,
                 approved_cel = ?4,
                 approved_ttl = ?5,
                 issued_app_id = ?6,
                 issued_token = ?7,
                 issued_expire = ?8
             WHERE id = ?1",
            params![
                id,
                who.path(),
                scopes_json,
                effective_cel,
                ttl,
                app_id,
                issued.token,
                issued.expire_time,
            ],
        )?;
        log_event_conn(
            &tx,
            &who.path(),
            "auth.device.approve",
            &format!("apps/{app_id}"),
        )?;
        tx.commit()?;
        drop(conn);
        self.get_device_authorization_by_user_code(&code)
    }

    /// Denies a pending device authorization as a signed-in human (`!is_agent`).
    pub fn deny_device_authorization(&self, who: &Principal, raw_user_code: &str) -> Result<()> {
        approver_scope_ceiling(who)?;
        let code = normalize_user_code(raw_user_code);
        let conn = self.conn();
        let changed = conn.execute(
            "UPDATE oauth_device_authorizations
             SET status = 'denied', approved_by = ?2
             WHERE user_code = ?1 AND status = 'pending'",
            params![code, who.path()],
        )?;
        if changed == 0 {
            return Err(Error::NotFound(format!(
                "pending device code \"{code}\" not found"
            )));
        }
        log_event_conn(&conn, &who.path(), "auth.device.deny", &code)?;
        Ok(())
    }

    /// RFC 8628 token polling (`POST /oauth/token` with `grant_type=urn:ietf:params:oauth:grant-type:device_code`).
    pub fn exchange_device_code(
        &self,
        device_code: &str,
        client_id: &str,
    ) -> std::result::Result<Value, OAuthError> {
        let bad = |error: &'static str, desc: &str| OAuthError {
            error,
            description: desc.into(),
        };
        if device_code.trim().is_empty() || client_id.trim().is_empty() {
            return Err(bad("invalid_request", "device_code and client_id are required"));
        }
        let mut conn = self.conn();
        let tx = conn
            .transaction()
            .map_err(|e| bad("server_error", &e.to_string()))?;
        #[allow(clippy::type_complexity)]
        let row: Option<(
            String,
            String,
            String,
            String,
            Option<String>,
            Option<i64>,
            Option<String>,
            Option<String>,
        )> = tx
            .query_row(
                "SELECT id, client_id, status, expire_time, approved_scopes, approved_ttl,
                        issued_app_id, issued_token
                 FROM oauth_device_authorizations WHERE device_code_hash = ?1",
                params![hash_secret(device_code.trim())],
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
            .optional()
            .map_err(|e| bad("server_error", &e.to_string()))?;

        let (id, stored_cid, status, expire_time, app_scopes_s, app_ttl, app_id, issued_tok) =
            row.ok_or_else(|| bad("expired_token", "device_code is unknown or expired"))?;
        if stored_cid != client_id.trim() {
            return Err(bad("invalid_grant", "client_id does not match device_code"));
        }
        let now = timefmt::now();
        match status.as_str() {
            "pending" => {
                if expire_time <= now {
                    return Err(bad("expired_token", "device_code has expired"));
                }
                let _ = tx.execute(
                    "UPDATE oauth_device_authorizations SET last_poll_time = ?2 WHERE id = ?1",
                    params![id, now],
                );
                let _ = tx.commit();
                Err(bad(
                    "authorization_pending",
                    "waiting for the user to approve this code",
                ))
            }
            "denied" => Err(bad("access_denied", "the user declined this request")),
            "consumed" => Err(bad("expired_token", "device_code was already used")),
            "approved" => {
                let token = issued_tok
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| bad("expired_token", "device_code was already consumed"))?;
                // Consume atomically and wipe the one-time token from the authorization table.
                tx.execute(
                    "UPDATE oauth_device_authorizations
                     SET status = 'consumed', issued_token = NULL
                     WHERE id = ?1",
                    params![id],
                )
                .map_err(|e| bad("server_error", &e.to_string()))?;
                tx.commit()
                    .map_err(|e| bad("server_error", &e.to_string()))?;
                let scopes: Vec<String> = app_scopes_s
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();
                Ok(json!({
                    "access_token": token,
                    "token_type": "Bearer",
                    "expires_in": app_ttl.unwrap_or(DEFAULT_TOKEN_TTL_SECONDS),
                    "scope": scopes.join(" "),
                    "client_id": format!("apps/{}", app_id.unwrap_or_default()),
                    "is_agent": true,
                }))
            }
            _ => Err(bad("expired_token", "device_code is no longer valid")),
        }
    }
}

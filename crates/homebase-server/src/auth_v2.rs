//! Homebase Auth v2 HTTP endpoints (`docs/auth-v2.md`):
//!
//! - Public config: `GET /v1/auth/config`
//! - Operator auth settings: `GET/PATCH /v1/auth/settings`
//! - Current identity: `GET /v1/auth/me`
//! - End-user auth:
//!   - `POST /v1/auth:signUp`
//!   - `POST /v1/auth:signInWithPassword`
//!   - `POST /v1/auth:signOut`
//!   - `POST /v1/auth:changePassword`
//!   - `POST /v1/auth:requestPasswordReset`
//!   - `POST /v1/auth:confirmPasswordReset`
//!   - `POST /v1/auth:createInvite` (superuser)
//! - Superuser lifecycle & auth:
//!   - `POST /v1/superusers:bootstrap`
//!   - `POST /v1/superusers:signInWithPassword`
//!   - `GET/POST /v1/superusers`, `DELETE /v1/superusers/{id}`
//! - Operator user actions:
//!   - `POST /v1/users/{id}:setPassword`
//!   - `POST /v1/users/{id}:createPasswordResetToken`
//!   - `POST /v1/users/{id}:revokeSessions`
//!   - `POST /v1/users/{id}:impersonate`

use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::Json;
use homestead_core::auth::SESSION_SECONDS;
use homestead_core::auth_v2::{PASSWORD_RESET_TTL_SECONDS, USER_INVITE_TTL_SECONDS};
use homestead_core::{AuthSettingsPatch, Error, Principal};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{raw_token, require, with_cookie, Auth};
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

const AUTH_RATE_WINDOW: Duration = Duration::from_secs(600);

fn require_human_superuser(hub: &Hub, who: &Principal) -> Result<(), ApiError> {
    let actor = hub.store.actor_context(who)?;
    if actor.is_agent {
        return Err(ApiError(Error::PermissionDenied(
            "agents cannot perform privileged auth administration".into(),
        )));
    }
    if !who.is_superuser() {
        return Err(ApiError(Error::PermissionDenied(
            "only superusers can perform this operation".into(),
        )));
    }
    Ok(())
}

fn require_human_not_agent(hub: &Hub, who: &Principal) -> Result<(), ApiError> {
    let actor = hub.store.actor_context(who)?;
    if actor.is_agent || matches!(who, Principal::App { .. } | Principal::Share { .. }) {
        return Err(ApiError(Error::PermissionDenied(
            "agents and apps cannot perform this auth operation".into(),
        )));
    }
    Ok(())
}

fn req_str<'a>(v: &'a Value, key: &str) -> Result<&'a str, ApiError> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid(format!("{key} is required"))))
}

fn req_secret<'a>(v: &'a Value, key: &str) -> Result<&'a str, ApiError> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid(format!("{key} is required"))))
}

fn wants_cookie(body: &Value) -> bool {
    body.get("set_cookie")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// `GET /v1/auth/config` — Public safe metadata for login/signup UIs.
pub async fn public_config(State(hub): State<AppState>) -> ApiResult {
    ok_json(hub.store.public_auth_config()?)
}

/// `GET /v1/auth/settings` — Operator auth configuration (superuser only, `!is_agent`).
pub async fn get_settings(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    require_human_superuser(&hub, &who)?;
    ok_json(hub.store.auth_settings()?)
}

/// `PATCH /v1/auth/settings` — Update auth configuration (superuser only, `!is_agent`).
pub async fn update_settings(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Json(patch): Json<AuthSettingsPatch>,
) -> ApiResult {
    require_human_superuser(&hub, &who)?;
    let updated = hub.store.update_auth_settings(patch, &who.path())?;
    ok_json(updated)
}

/// `GET /v1/auth/me` — Current authenticated principal, groups, and account snapshot.
pub async fn me(State(hub): State<AppState>, headers: HeaderMap) -> ApiResult {
    let who = require(&hub, &headers)?;
    let actor = hub.store.actor_context(&who)?;
    let mut body = json!({
        "kind": actor.kind.as_str(),
        "principal": who.path(),
        "is_superuser": actor.is_superuser,
        "is_agent": actor.is_agent,
        "groups": actor.groups,
    });
    match &who {
        Principal::Superuser { id, .. } => {
            let su = hub.store.get_superuser(id)?;
            body["superuser"] = serde_json::to_value(&su).unwrap_or(Value::Null);
            body["has_password"] = json!(hub.store.has_password(&su.path)?);
        }
        Principal::User { id, .. } => {
            let user = hub.store.get("users", id)?;
            body["user"] = user.to_json();
            body["has_password"] = json!(hub.store.has_password(&user.path())?);
        }
        Principal::Person { id, role } => {
            body["role"] = json!(role);
            if let Ok(rec) = hub.store.get("people", id) {
                body["person"] = rec.to_json();
            }
        }
        Principal::App {
            scopes,
            extensions,
            person,
            ..
        } => {
            body["scopes"] = json!(scopes);
            body["extensions"] = json!(extensions);
            if let Some((pid, role)) = person {
                body["acting_for"] = json!(format!("people/{pid}"));
                body["acting_for_role"] = json!(role);
            }
        }
        Principal::Share { share, .. } => {
            body["share"] = json!(format!("shares/{share}"));
        }
    }
    ok_json(body)
}

/// `POST /v1/auth:signUp` — Self-service user registration (subject to `signup_mode`).
pub async fn sign_up(State(hub): State<AppState>, Json(body): Json<Value>) -> ApiResult {
    hub.limiter_check("auth:signup", 20, AUTH_RATE_WINDOW)?;
    let email = req_str(&body, "email")?;
    let password = req_secret(&body, "password")?;
    let display_name = body.get("display_name").and_then(Value::as_str);
    let invite_token = body.get("invite_token").and_then(Value::as_str);
    let (user, issued) = hub
        .store
        .sign_up_user(email, password, display_name, invite_token)?;
    let payload = json!({
        "token": issued.token,
        "expire_time": issued.expire_time,
        "user": user.to_json(),
    });
    if wants_cookie(&body) {
        with_cookie(&hub, &payload, Some(&issued.token), SESSION_SECONDS)
    } else {
        ok_json(payload)
    }
}

/// `POST /v1/auth:signInWithPassword` — End-user email + password sign-in.
pub async fn sign_in_with_password(
    State(hub): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult {
    let email = req_str(&body, "email")?;
    let password = req_secret(&body, "password")?;
    hub.limiter_check(
        &format!("auth:signin:{}", email.to_ascii_lowercase()),
        20,
        AUTH_RATE_WINDOW,
    )?;
    let (user, issued) = hub.store.sign_in_user_with_password(email, password)?;
    let payload = json!({
        "token": issued.token,
        "expire_time": issued.expire_time,
        "user": user.to_json(),
    });
    if wants_cookie(&body) {
        with_cookie(&hub, &payload, Some(&issued.token), SESSION_SECONDS)
    } else {
        ok_json(payload)
    }
}

/// `POST /v1/auth:signOut` — Revokes the active session token and clears the session cookie.
pub async fn sign_out(State(hub): State<AppState>, headers: HeaderMap) -> ApiResult {
    let _who = require(&hub, &headers)?;
    if let Some(tok) = raw_token(&headers) {
        hub.store.revoke_token(tok)?;
    }
    with_cookie(&hub, &json!({ "signed_out": true }), None, 0)
}

/// `POST /v1/auth:changePassword` — Changes password for the signed-in user or superuser (`!is_agent`).
pub async fn change_password(
    State(hub): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult {
    let who = require(&hub, &headers)?;
    require_human_not_agent(&hub, &who)?;
    if !matches!(who, Principal::User { .. } | Principal::Superuser { .. }) {
        return Err(ApiError(Error::FailedPrecondition(
            "password change is only supported for users and superusers".into(),
        )));
    }
    let current = req_secret(&body, "current_password")?;
    let new_pw = req_secret(&body, "new_password")?;
    let revoke_others = body
        .get("revoke_other_sessions")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let tok = raw_token(&headers);
    hub.store
        .change_password(&who.path(), current, new_pw, tok, revoke_others)?;
    ok_json(json!({ "changed": true }))
}

/// `POST /v1/auth:requestPasswordReset` — Uniform 200 response (no account enumeration).
pub async fn request_password_reset(
    State(hub): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult {
    let email = req_str(&body, "email")?;
    hub.limiter_check(
        &format!("auth:reset:{}", email.to_ascii_lowercase()),
        10,
        AUTH_RATE_WINDOW,
    )?;
    if let Some(tok) = hub.store.request_password_reset(email)? {
        eprintln!(
            "homebase auth: password reset token for {} (expires {}): {}",
            email.trim().to_ascii_lowercase(),
            tok.expire_time,
            tok.token
        );
    }
    ok_json(json!({ "requested": true }))
}

/// `POST /v1/auth:confirmPasswordReset` — Consumes one-time reset token, updates password,
/// and revokes all existing sessions for that principal.
pub async fn confirm_password_reset(
    State(hub): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult {
    hub.limiter_check("auth:reset:confirm", 20, AUTH_RATE_WINDOW)?;
    let token = req_str(&body, "token")?;
    let new_pw = req_secret(&body, "new_password")?;
    hub.store.confirm_password_reset(token, new_pw)?;
    ok_json(json!({ "reset": true }))
}

/// `POST /v1/auth:createInvite` — Superuser mints a `user_invite` token for `invite_only` sign-up.
pub async fn create_invite(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Json(body): Json<Value>,
) -> ApiResult {
    require_human_superuser(&hub, &who)?;
    let email = body.get("email").and_then(Value::as_str);
    let ttl = body
        .get("ttl_seconds")
        .and_then(Value::as_i64)
        .unwrap_or(USER_INVITE_TTL_SECONDS);
    let res = hub.store.create_verification_token(
        "user_invite",
        None,
        email,
        ttl,
        &who.path(),
    )?;
    ok_json(res)
}

/// `POST /v1/superusers:bootstrap` — Creates the initial superuser when none exist.
pub async fn bootstrap_superuser(
    State(hub): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult {
    hub.limiter_check("superusers:bootstrap", 10, AUTH_RATE_WINDOW)?;
    if hub.store.has_superuser()? {
        return Err(ApiError(Error::FailedPrecondition(
            "a superuser already exists; sign in instead".into(),
        )));
    }
    if hub.has_setup_code() {
        let code = body
            .get("setup_code")
            .or_else(|| body.get("bootstrap_code"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError(Error::PermissionDenied("setup_code is required".into())))?;
        hub.check_setup_code(code)?;
    }
    let email = req_str(&body, "email")?;
    let password = req_secret(&body, "password")?;
    let display_name = body.get("display_name").and_then(Value::as_str);
    let (su, issued) = hub
        .store
        .bootstrap_superuser(email, password, display_name)?;
    hub.finish_setup();
    let payload = json!({
        "token": issued.token,
        "expire_time": issued.expire_time,
        "superuser": su,
    });
    if wants_cookie(&body) {
        with_cookie(&hub, &payload, Some(&issued.token), SESSION_SECONDS)
    } else {
        ok_json(payload)
    }
}

/// `POST /v1/superusers:signInWithPassword` — Superuser email + password sign-in.
pub async fn sign_in_superuser(
    State(hub): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult {
    let email = req_str(&body, "email")?;
    let password = req_secret(&body, "password")?;
    hub.limiter_check(
        &format!("superusers:signin:{}", email.to_ascii_lowercase()),
        20,
        AUTH_RATE_WINDOW,
    )?;
    let (su, issued) = hub.store.sign_in_superuser_with_password(email, password)?;
    let payload = json!({
        "token": issued.token,
        "expire_time": issued.expire_time,
        "superuser": su,
    });
    if wants_cookie(&body) {
        with_cookie(&hub, &payload, Some(&issued.token), SESSION_SECONDS)
    } else {
        ok_json(payload)
    }
}

/// `GET /v1/superusers` — List operators (superuser only, `!is_agent`).
pub async fn list_superusers(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    require_human_superuser(&hub, &who)?;
    ok_json(json!({ "results": hub.store.list_superusers()? }))
}

#[derive(Deserialize)]
pub struct CreateSuperuserReq {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

/// `POST /v1/superusers` — Create an operator (superuser only, `!is_agent`).
pub async fn create_superuser(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Json(req): Json<CreateSuperuserReq>,
) -> ApiResult {
    require_human_superuser(&hub, &who)?;
    let su = hub.store.create_superuser(
        &req.email,
        &req.password,
        req.display_name.as_deref(),
        &who.path(),
    )?;
    ok_json(su)
}

/// `DELETE /v1/superusers/{id}` — Delete an operator (refuses last superuser, `!is_agent`).
pub async fn delete_superuser(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_human_superuser(&hub, &who)?;
    hub.store.delete_superuser(&id, &who.path())?;
    ok_json(json!({ "deleted": true, "path": format!("superusers/{id}") }))
}

/// Dispatches custom methods on `/v1/users/{id}:{method}` (called from `resource_method` in `lib.rs`).
pub(crate) fn user_custom_method(
    hub: &Hub,
    who: &Principal,
    id: &str,
    method: &str,
    body: &Value,
) -> Option<ApiResult> {
    let target_path = format!("users/{id}");
    match method {
        "setPassword" => Some((|| {
            require_human_superuser(hub, who)?;
            let password = req_secret(body, "password")?;
            let revoke = body
                .get("revoke_sessions")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            hub.store
                .set_password_admin(&target_path, password, revoke, &who.path())?;
            ok_json(json!({ "updated": true, "path": target_path }))
        })()),
        "createPasswordResetToken" => Some((|| {
            require_human_superuser(hub, who)?;
            let user = hub.store.get("users", id)?;
            if user.delete_time.is_some() {
                return Err(ApiError(Error::NotFound(format!("{target_path} not found"))));
            }
            let email = user.data.get("email").and_then(Value::as_str);
            let ttl = body
                .get("ttl_seconds")
                .and_then(Value::as_i64)
                .unwrap_or(PASSWORD_RESET_TTL_SECONDS);
            let res = hub.store.create_verification_token(
                "password_reset",
                Some(&target_path),
                email,
                ttl,
                &who.path(),
            )?;
            ok_json(res)
        })()),
        "revokeSessions" => Some((|| {
            let is_self = who.path() == target_path;
            if !is_self {
                require_human_superuser(hub, who)?;
            } else {
                require_human_not_agent(hub, who)?;
            }
            let revoked = hub.store.revoke_principal_sessions(&target_path, &who.path())?;
            ok_json(json!({ "revoked": revoked, "path": target_path }))
        })()),
        "impersonate" => Some((|| {
            require_human_superuser(hub, who)?;
            let ttl = body.get("ttl_seconds").and_then(Value::as_i64);
            let (user, issued) = hub.store.impersonate_user(id, ttl, &who.path())?;
            ok_json(json!({
                "token": issued.token,
                "expire_time": issued.expire_time,
                "user": user.to_json(),
            }))
        })()),
        _ => None,
    }
}

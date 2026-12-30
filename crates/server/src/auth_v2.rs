//! Homestead Auth v2 HTTP endpoints (`docs/auth-v2.md`):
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

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::IntoResponse;
use axum::Json;
use homestead_core::auth::SESSION_SECONDS;
use homestead_core::auth_v2::{PASSWORD_RESET_TTL_SECONDS, USER_INVITE_TTL_SECONDS};
use homestead_core::{
    AuthSettingsPatch, Error, ExternalUserProfile, Principal, UpsertOAuthProviderInput,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{
    admin_cookie, is_console_request, raw_token, redirect, require, with_admin_cookie, with_cookie,
    Auth,
};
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
    if actor.is_agent || matches!(who, Principal::App { .. }) {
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
pub async fn me(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    let actor = hub.store.actor_context(&who)?;
    let mut body = json!({
        "kind": actor.kind.as_str(),
        "principal": who.path(),
        "is_superuser": actor.is_superuser,
        "is_agent": actor.is_agent,
        "groups": actor.groups,
    });
    match &who {
        Principal::Anonymous => {
            return Err(ApiError(Error::Unauthenticated("sign in first".into())));
        }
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
        Principal::App {
            scopes,
            extensions,
            user,
            ..
        } => {
            body["scopes"] = json!(scopes);
            body["extensions"] = json!(extensions);
            if let Some(u) = user {
                body["acting_for"] = json!(u.path);
                body["acting_for_role"] = json!(if u.is_superuser { "admin" } else { "user" });
            }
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

/// `POST /v1/auth:signOut` — Revokes the active session token and clears the matching session cookie.
pub async fn sign_out(State(hub): State<AppState>, headers: HeaderMap) -> ApiResult {
    let who = require(&hub, &headers)?;
    if let Some(tok) = raw_token(&headers) {
        hub.store.revoke_token(tok)?;
    }
    if is_console_request(&headers) && (admin_cookie(&headers).is_some() || who.is_superuser()) {
        with_admin_cookie(&hub, &json!({ "signed_out": true }), None, 0)
    } else {
        with_cookie(&hub, &json!({ "signed_out": true }), None, 0)
    }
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
        if !hub
            .store
            .has_enabled_auth_hook(homestead_core::HookEvent::AuthPasswordResetRequested)?
        {
            eprintln!(
                "homestead auth: password reset token for {} (expires {}): {}",
                email.trim().to_ascii_lowercase(),
                tok.expire_time,
                tok.token
            );
        }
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

/// `POST /v1/auth:createInvite` — Superuser, `groups/admins`, or delegated group manager
/// mints a `user_invite` token for `invite_only` sign-up (optionally bound to email & initial groups).
pub async fn create_invite(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Json(body): Json<Value>,
) -> ApiResult {
    require_human_not_agent(&hub, &who)?;
    let actor = hub.store.actor_context(&who)?;
    let email = body.get("email").and_then(Value::as_str);
    let ttl = body
        .get("ttl_seconds")
        .and_then(Value::as_i64)
        .unwrap_or(USER_INVITE_TTL_SECONDS);
    let groups: Vec<String> = match body.get("groups") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| ApiError(Error::invalid("groups must be an array of group paths")))
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(ApiError(Error::invalid("groups must be an array of group paths"))),
    };

    let is_global_admin = who.is_superuser() || actor.in_group("groups/admins");
    if !is_global_admin {
        if groups.is_empty() {
            return Err(ApiError(Error::PermissionDenied(
                "only superusers, admins, or delegated group managers (specifying groups) can create invites".into(),
            )));
        }
        for g in &groups {
            let canon = homestead_core::groups::canonical_group_path(g);
            if canon == "groups/admins" {
                return Err(ApiError(Error::PermissionDenied(
                    "only superusers or global admins can invite into groups/admins".into(),
                )));
            }
            if !hub.store.is_group_manager(&actor.principal, &canon)? {
                return Err(ApiError(Error::PermissionDenied(format!(
                    "caller is not a manager of {canon}"
                ))));
            }
        }
    }

    let metadata = match body.get("metadata") {
        None | Some(Value::Null) => None,
        Some(v @ Value::Object(_)) => Some(v),
        Some(_) => {
            return Err(ApiError(Error::invalid(
                "metadata must be a JSON object",
            )));
        }
    };

    let res = hub.store.create_user_invite_with_metadata(
        email,
        &groups,
        metadata,
        ttl,
        &actor.principal,
    )?;
    ok_json(res)
}

/// `GET /v1/auth/invites` — Lists user invites (metadata only; never returns raw tokens).
pub async fn list_invites(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    require_human_not_agent(&hub, &who)?;
    let actor = hub.store.actor_context(&who)?;
    let is_global_admin = who.is_superuser() || actor.in_group("groups/admins");
    let created_by = if is_global_admin {
        None
    } else {
        Some(actor.principal.as_str())
    };
    let results = hub.store.list_user_invites(created_by)?;
    ok_json(json!({ "results": results }))
}

/// `DELETE /v1/auth/invites/{id}` — Revokes an unconsumed user invite.
pub async fn revoke_invite(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_human_not_agent(&hub, &who)?;
    let actor = hub.store.actor_context(&who)?;
    let is_global_admin = who.is_superuser() || actor.in_group("groups/admins");
    let only_creator = if is_global_admin {
        None
    } else {
        Some(actor.principal.as_str())
    };
    hub.store
        .revoke_user_invite(&id, &actor.principal, only_creator)?;
    ok_json(json!({ "revoked": true, "id": id }))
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
    let homestead_name = body
        .get("homestead_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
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
    let (su, issued) = hub
        .store
        .bootstrap_superuser(email, password, display_name)?;
    if let Some(name) = homestead_name {
        hub.store.put_setting("homestead_name", name)?;
    }
    if let Some(emblem) = next_emblem {
        hub.store.put_setting("homestead_emblem", emblem)?;
    }
    if let Some(accent) = next_accent {
        hub.store.put_setting("homestead_accent_color", accent)?;
    }
    hub.finish_setup();
    let payload = json!({
        "token": issued.token,
        "expire_time": issued.expire_time,
        "superuser": su,
    });
    if wants_cookie(&body) {
        with_admin_cookie(&hub, &payload, Some(&issued.token), SESSION_SECONDS)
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
        with_admin_cookie(&hub, &payload, Some(&issued.token), SESSION_SECONDS)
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

/// `POST /v1/superusers/{id}:{method}` — Passkey & access-revocation methods for superusers.
pub async fn superuser_method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST superusers/{id_method} needs a method, such as {id_method}:startPasskeyRegistration"
        ))));
    };
    let body = if body.is_empty() {
        json!({})
    } else {
        crate::parse_json(&body)?
    };
    crate::auth::account_method(&hub, &who, &format!("superusers/{id}"), method, &body)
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
        "startPasskeyRegistration" | "finishPasskeyRegistration" | "revokeAllAccess" => {
            Some(crate::auth::account_method(
                hub,
                who,
                &target_path,
                method,
                body,
            ))
        }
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

// ---- External OAuth2 / OIDC for `users` (Phase 2) -------------------------

fn validate_redirect_to(hub: &Hub, raw: Option<&str>) -> Result<Option<String>, ApiError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if s.starts_with('/') && !s.starts_with("//") {
        return Ok(Some(s.to_string()));
    }
    let origin = hub.origin().trim_end_matches('/').to_string();
    if s == origin || s.starts_with(&format!("{origin}/")) {
        return Ok(Some(s.to_string()));
    }
    Err(ApiError(Error::invalid(
        "redirect_to must be a relative path starting with / or match this server's origin",
    )))
}

fn optional_link_user_id(hub: &Hub, headers: &HeaderMap) -> Result<Option<String>, ApiError> {
    let Some(tok) = raw_token(headers) else {
        return Ok(None);
    };
    let who = hub.store.authenticate(tok)?;
    let actor = hub.store.actor_context(&who)?;
    if actor.is_agent {
        return Err(ApiError(Error::PermissionDenied(
            "agents cannot link external OAuth identities".into(),
        )));
    }
    match who {
        Principal::User { id, .. } => Ok(Some(id)),
        Principal::Superuser { .. } => Err(ApiError(Error::PermissionDenied(
            "external OAuth2 is for end-users only and cannot be linked to superusers".into(),
        ))),
        _ => Ok(None),
    }
}

/// `GET /v1/auth/oauth/providers` — List configured OAuth2/OIDC providers (superuser only).
pub async fn list_oauth_providers(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    require_human_superuser(&hub, &who)?;
    ok_json(json!({ "results": hub.store.list_oauth_providers()? }))
}

/// `POST /v1/auth/oauth/providers` — Create or update an OAuth2/OIDC provider (superuser only).
pub async fn upsert_oauth_provider(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Json(input): Json<UpsertOAuthProviderInput>,
) -> ApiResult {
    require_human_superuser(&hub, &who)?;
    let saved = hub.store.upsert_oauth_provider(input, &who.path())?;
    ok_json(saved)
}

/// `DELETE /v1/auth/oauth/providers/{id}` — Remove an OAuth2/OIDC provider (superuser only).
pub async fn delete_oauth_provider(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_human_superuser(&hub, &who)?;
    hub.store.delete_oauth_provider(&id, &who.path())?;
    ok_json(json!({ "deleted": true, "id": id }))
}

#[derive(Deserialize, Default)]
pub struct StartOAuthQuery {
    #[serde(default)]
    pub redirect_to: Option<String>,
    #[serde(default)]
    pub invite_token: Option<String>,
}

fn parse_provider_start_param(param: &str) -> Result<&str, ApiError> {
    param
        .strip_suffix(":start")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::NotFound(format!("no OAuth action \"{param}\""))))
}

/// `GET /v1/auth/oauth/{provider}:start` — Browser redirect start for external OAuth2/OIDC.
pub async fn start_oauth_get(
    State(hub): State<AppState>,
    Path(provider_action): Path<String>,
    headers: HeaderMap,
    Query(q): Query<StartOAuthQuery>,
) -> ApiResult {
    hub.limiter_check("auth:oauth:start", 60, AUTH_RATE_WINDOW)?;
    let provider = parse_provider_start_param(&provider_action)?;
    let redirect_to = validate_redirect_to(&hub, q.redirect_to.as_deref())?;
    let link_uid = optional_link_user_id(&hub, &headers)?;
    let base = crate::oauth::base_url(&hub, &headers);
    let callback = format!("{base}/v1/auth/oauth/{provider}/callback");
    let started = hub.store.start_oauth_login(
        provider,
        &callback,
        redirect_to.as_deref(),
        link_uid.as_deref(),
        q.invite_token.as_deref(),
    )?;
    Ok(redirect(&started.authorization_url).into_response())
}

/// `POST /v1/auth/oauth/{provider}:start` — JSON start returning `{ authorization_url, state, provider_id }`.
pub async fn start_oauth_post(
    State(hub): State<AppState>,
    Path(provider_action): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult {
    hub.limiter_check("auth:oauth:start", 60, AUTH_RATE_WINDOW)?;
    let provider = parse_provider_start_param(&provider_action)?;
    let redirect_to = validate_redirect_to(&hub, body.get("redirect_to").and_then(Value::as_str))?;
    let invite_token = body.get("invite_token").and_then(Value::as_str);
    let link_uid = optional_link_user_id(&hub, &headers)?;
    let base = crate::oauth::base_url(&hub, &headers);
    let callback = format!("{base}/v1/auth/oauth/{provider}/callback");
    let started = hub.store.start_oauth_login(
        provider,
        &callback,
        redirect_to.as_deref(),
        link_uid.as_deref(),
        invite_token,
    )?;
    ok_json(json!({
        "provider_id": started.provider_id,
        "state": started.state,
        "authorization_url": started.authorization_url,
        "callback_url": callback,
    }))
}

#[derive(Deserialize)]
pub struct OAuthCallbackQuery {
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub error_description: Option<String>,
}

fn exchange_external_oauth(
    provider: &homestead_core::OAuthProviderConfig,
    code: &str,
    code_verifier: &str,
    callback_url: &str,
) -> Result<ExternalUserProfile, Error> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .build();

    let mut form_params = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", callback_url),
        ("client_id", provider.client_id.as_str()),
        ("code_verifier", code_verifier),
    ];
    if !provider.client_secret.is_empty() {
        form_params.push(("client_secret", provider.client_secret.as_str()));
    }

    let token_res = agent
        .post(&provider.token_url)
        .set("Accept", "application/json")
        .send_form(&form_params)
        .map_err(|e| Error::Unauthenticated(format!("OAuth token exchange failed: {e}")))?;
    let token_json: Value = token_res
        .into_json()
        .map_err(|e| Error::Unauthenticated(format!("OAuth token response was not JSON: {e}")))?;
    let access_token = token_json
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            let err_desc = token_json
                .get("error_description")
                .or_else(|| token_json.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("missing access_token");
            Error::Unauthenticated(format!("OAuth token exchange rejected: {err_desc}"))
        })?;

    let info_res = agent
        .get(&provider.userinfo_url)
        .set("Authorization", &format!("Bearer {access_token}"))
        .set("Accept", "application/json")
        .set("User-Agent", "homestead-oauth/1.0")
        .call()
        .map_err(|e| Error::Unauthenticated(format!("OAuth userinfo fetch failed: {e}")))?;
    let info: Value = info_res
        .into_json()
        .map_err(|e| Error::Unauthenticated(format!("OAuth userinfo response was not JSON: {e}")))?;

    let provider_user_id = info
        .get("sub")
        .or_else(|| info.get("id"))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .unwrap_or_default();

    let mut email = info
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut email_verified = info
        .get("email_verified")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // GitHub `/user` may omit private emails; check `/user/emails` on GitHub's API origin when needed.
    if provider.kind == "github" && (email.is_none() || !email_verified) {
        let emails_url = format!("{}/emails", provider.userinfo_url.trim_end_matches('/'));
        if let Ok(em_res) = agent
            .get(&emails_url)
            .set("Authorization", &format!("Bearer {access_token}"))
            .set("Accept", "application/json")
            .set("User-Agent", "homestead-oauth/1.0")
            .call()
        {
            if let Ok(Value::Array(items)) = em_res.into_json::<Value>() {
                let best = items
                    .iter()
                    .find(|i| {
                        i.get("primary").and_then(Value::as_bool).unwrap_or(false)
                            && i.get("verified").and_then(Value::as_bool).unwrap_or(false)
                    })
                    .or_else(|| {
                        items
                            .iter()
                            .find(|i| i.get("verified").and_then(Value::as_bool).unwrap_or(false))
                    });
                if let Some(entry) = best {
                    if let Some(em) = entry.get("email").and_then(Value::as_str) {
                        email = Some(em.to_string());
                        email_verified = entry
                            .get("verified")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                    }
                }
            }
        }
    }

    let display_name = info
        .get("name")
        .or_else(|| info.get("preferred_username"))
        .or_else(|| info.get("login"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let avatar = info
        .get("picture")
        .or_else(|| info.get("avatar_url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    Ok(ExternalUserProfile {
        provider_user_id,
        email,
        email_verified,
        display_name,
        avatar,
    })
}

/// `GET /v1/auth/oauth/{provider}/callback` — Completes external OAuth2/OIDC sign-in or linking.
pub async fn oauth_callback(
    State(hub): State<AppState>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    Query(q): Query<OAuthCallbackQuery>,
) -> ApiResult {
    hub.limiter_check("auth:oauth:callback", 60, AUTH_RATE_WINDOW)?;
    if let Some(err) = q.error.as_deref().filter(|s| !s.is_empty()) {
        let desc = q.error_description.as_deref().unwrap_or(err);
        return Err(ApiError(Error::Unauthenticated(format!(
            "OAuth provider returned error: {desc}"
        ))));
    }
    let state = q
        .state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid("state is required")))?;
    let code = q
        .code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid("code is required")))?;

    let consumed = hub.store.consume_oauth_state(&provider, state)?;
    let base = crate::oauth::base_url(&hub, &headers);
    let callback_url = format!("{base}/v1/auth/oauth/{}/callback", consumed.provider.id);

    let provider_cfg = consumed.provider.clone();
    let code_owned = code.to_string();
    let verifier_owned = consumed.code_verifier.clone();
    let cb_owned = callback_url.clone();

    let profile = tokio::task::spawn_blocking(move || {
        exchange_external_oauth(&provider_cfg, &code_owned, &verifier_owned, &cb_owned)
    })
    .await
    .map_err(|e| ApiError(Error::Internal(format!("OAuth worker failed: {e}"))))?
    .map_err(ApiError)?;

    let completed = hub.store.complete_oauth_login(
        &consumed.provider.id,
        profile,
        consumed.link_user_id.as_deref(),
        consumed.invite_token.as_deref(),
    )?;

    let wants_json = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("application/json"));

    if let Some(dest) = consumed.redirect_to.as_deref() {
        if !wants_json {
            let mut res = redirect(dest).into_response();
            if let Ok(v) = HeaderValue::from_str(&hub.session_cookie(
                Some(&completed.token.token),
                SESSION_SECONDS,
            )) {
                res.headers_mut().append(header::SET_COOKIE, v);
            }
            return Ok(res);
        }
    }

    let payload = json!({
        "token": completed.token.token,
        "expire_time": completed.token.expire_time,
        "user": completed.user.to_json(),
        "provider_id": completed.provider_id,
        "created": completed.created,
        "linked": completed.linked,
    });
    with_cookie(&hub, &payload, Some(&completed.token.token), SESSION_SECONDS)
}

/// `GET /v1/auth/identities` — Lists linked external OAuth identities for the signed-in user.
pub async fn list_identities(State(hub): State<AppState>, headers: HeaderMap) -> ApiResult {
    let who = require(&hub, &headers)?;
    let Principal::User { id, .. } = who else {
        return Err(ApiError(Error::PermissionDenied(
            "only end-users have linked OAuth identities".into(),
        )));
    };
    ok_json(json!({ "results": hub.store.list_user_oauth_identities(&id)? }))
}

/// `DELETE /v1/auth/identities/{id}` — Unlinks an external OAuth identity (blocks removing last login method).
pub async fn unlink_identity(
    State(hub): State<AppState>,
    headers: HeaderMap,
    Path(identity_id): Path<String>,
) -> ApiResult {
    let who = require(&hub, &headers)?;
    require_human_not_agent(&hub, &who)?;
    let Principal::User { id, .. } = &who else {
        return Err(ApiError(Error::PermissionDenied(
            "only end-users can unlink their OAuth identities".into(),
        )));
    };
    hub.store
        .unlink_oauth_identity(id, &identity_id, &who.path())?;
    ok_json(json!({ "deleted": true, "id": identity_id }))
}

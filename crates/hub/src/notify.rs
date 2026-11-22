//! Notifications.
//!
//! | What | Route | Who |
//! | --- | --- | --- |
//! | Outbox and feed | `GET /v1/notifications?state=&person=` | admins see all; others see their own |
//! | Mark copied or sent | `POST /v1/notifications/{id}:markSent` | admins |
//! | Email settings | `GET`/`PATCH`/`DELETE /v1/homestead/email-settings` | admins |
//!
//! From a handler: `homestead.notify(["people/june"], "New photos!", {share: "shares/sh…"})`.
//! Links must point at this Homestead or the app's own origin, so an app
//! can't use the family's trust to send people elsewhere.

use axum::extract::{Path, Query, State};
use homestead_core::notify::{EmailSettings, Notification};
use homestead_core::{Error, Principal, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

fn people_list(v: &Value) -> Result<Vec<String>> {
    match v {
        Value::String(s) => Ok(vec![s.clone()]),
        Value::Array(_) => serde_json::from_value(v.clone())
            .map_err(|_| Error::invalid("people must be a list of person paths")),
        _ => Err(Error::invalid(
            "people must be a person path or a list of them",
        )),
    }
}

/// `homestead.notify(people, message, {link, share})`
pub fn send_from_app(
    hub: &Hub,
    who: &Principal,
    people: &Value,
    message: &str,
    opts: &Value,
) -> Result<Value> {
    let Principal::App {
        id: app_id, scopes, ..
    } = who
    else {
        return Err(Error::PermissionDenied(
            "only apps send notifications this way".into(),
        ));
    };
    if !scopes.iter().any(|s| s == "notifications:write") {
        return Err(Error::PermissionDenied(format!(
            "apps/{app_id} needs the notifications:write permission to send messages"
        )));
    }
    let mut share_path = None;
    let link = match (
        opts.get("share").and_then(Value::as_str),
        opts.get("link").and_then(Value::as_str),
    ) {
        (Some(share), _) => {
            let sid = share.strip_prefix("shares/").unwrap_or(share);
            let s = hub.store.share(sid)?;
            if s.app != format!("apps/{app_id}") {
                return Err(Error::NotFound(format!("shares/{sid} not found")));
            }
            share_path = Some(format!("shares/{sid}"));
            Some(format!("{}/v1/shares/{sid}:open", hub.origin()))
        }
        (None, Some(link)) => {
            let ours = [
                format!("{}/", hub.origin()),
                format!("{}/", hub.app_origin(app_id)),
            ];
            if !ours.iter().any(|p| link.starts_with(p.as_str())) {
                return Err(Error::invalid(
                    "links must point at this Homestead or the app's own pages",
                ));
            }
            Some(link.to_string())
        }
        (None, None) => None,
    };
    let mut queued = Vec::new();
    for person in people_list(people)? {
        // A personal app only talks to its own person.
        if let Principal::App { owner: Some(o), .. } = who {
            if person != format!("people/{o}") {
                return Err(Error::PermissionDenied(format!(
                    "apps/{app_id} is {o}'s own app; it can only message them"
                )));
            }
        }
        let link = match &share_path {
            Some(share) => Some(
                first_time_link(hub, &person, share)?
                    .unwrap_or_else(|| link.clone().unwrap_or_default()),
            ),
            None => link.clone(),
        };
        let n = hub
            .store
            .queue_notification(app_id, &person, message, link.as_deref())?;
        if n.channel == "email" {
            deliver_email(hub, &n);
        }
        queued.push(n);
    }
    serde_json::to_value(queued).map_err(|e| Error::Internal(e.to_string()))
}

/// Someone who has never signed in on any device can't open a share link
/// yet, so they get an invite that leads straight to the share instead.
fn first_time_link(hub: &Hub, person: &str, share: &str) -> Result<Option<String>> {
    let person = if person.starts_with("people/") {
        person.to_string()
    } else {
        format!("people/{person}")
    };
    if !hub.store.devices(&person)?.is_empty() || !hub.store.passkeys(&person)?.is_empty() {
        return Ok(None);
    }
    let sid = share.trim_start_matches("shares/");
    if !hub.store.share(sid)?.open_to(&person) {
        return Ok(None);
    }
    let (invite, secret) = hub.store.create_invite(&person, None)?;
    hub.store.set_invite_share(&invite.id, share)?;
    Ok(Some(format!("{}/i/{}#{}", hub.origin(), invite.id, secret)))
}

/// Sends an email in the background and records how it went.
fn deliver_email(hub: &Hub, n: &Notification) {
    let (Ok(Some(settings)), Ok(person)) = (
        hub.store.email_settings(),
        hub.store
            .get("people", n.person.trim_start_matches("people/")),
    ) else {
        return;
    };
    let Some(to) = person
        .data
        .get("email")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return;
    };
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let homestead = hub
        .store
        .setting("homestead_name")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Your Homestead".into());
    let subject = format!(
        "{homestead}: {}",
        n.message.chars().take(60).collect::<String>()
    );
    let body = match &n.link {
        Some(link) => format!("{}\n\n{link}\n", n.message),
        None => format!("{}\n", n.message),
    };
    let id = n.id.clone();
    let Some(hub) = hub.shared() else {
        return;
    };
    handle.spawn(async move {
        let outcome = send(&settings, &to, &subject, &body).await;
        let _ = match outcome {
            Ok(()) => hub.store.mark_notification(&id, true, None),
            Err(e) => hub.store.mark_notification(&id, false, Some(&e)),
        };
    });
}

async fn send(
    s: &EmailSettings,
    to: &str,
    subject: &str,
    body: &str,
) -> std::result::Result<(), String> {
    use lettre::message::Mailbox;
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

    let from: Mailbox = s
        .from_address
        .parse()
        .map_err(|e| format!("bad from address: {e}"))?;
    let to: Mailbox = to.parse().map_err(|e| format!("bad email address: {e}"))?;
    let email = Message::builder()
        .from(from)
        .to(to)
        .subject(subject)
        .body(body.to_string())
        .map_err(|e| e.to_string())?;
    let mut transport = AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&s.smtp_host)
        .map_err(|e| e.to_string())?
        .port(s.smtp_port);
    if !s.username.is_empty() {
        transport = transport.credentials(Credentials::new(s.username.clone(), s.password.clone()));
    }
    transport
        .build()
        .send(email)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[derive(Deserialize)]
pub struct ListQuery {
    state: Option<String>,
    person: Option<String>,
}

pub async fn list(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListQuery>,
) -> ApiResult {
    let person = match &who {
        _ if who.is_admin() => q.person.clone(),
        Principal::Person { id, .. } => Some(format!("people/{id}")),
        _ => {
            return Err(ApiError(Error::PermissionDenied(
                "only people read notifications".into(),
            )))
        }
    };
    ok_json(
        json!({"results": hub.store.notifications(person.as_deref(), q.state.as_deref(), 200)?}),
    )
}

pub async fn method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    match id_method.split_once(':') {
        Some((id, "markSent")) => ok_json(hub.store.mark_notification(id, true, None)?),
        _ => Err(ApiError(Error::NotFound(format!(
            "no method at notifications/{id_method}"
        )))),
    }
}

pub async fn get_email_settings(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    ok_json(json!({"path": "homestead/email-settings", "settings": hub.store.email_settings()?}))
}

pub async fn set_email_settings(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let settings: EmailSettings = serde_json::from_value(body)
        .map_err(|e| ApiError(Error::invalid(format!("bad email settings: {e}"))))?;
    let saved = hub.store.set_email_settings(settings)?;
    hub.store.log_auth(
        &who.path(),
        "email_settings.update",
        "homestead/email-settings",
    )?;
    ok_json(json!({"path": "homestead/email-settings", "settings": saved}))
}

pub async fn clear_email_settings(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    hub.store.clear_email_settings()?;
    ok_json(json!({}))
}

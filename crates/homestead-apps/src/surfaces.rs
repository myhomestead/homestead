//! Shared pages ("surfaces") and how guests reach them.
//!
//! | What | Route | Who |
//! | --- | --- | --- |
//! | List shares | `GET /v1/shares?person=&app=` | admins (all), signed-in people (their active shares) |
//! | One share and its responses | `GET /v1/shares/{id}` | admins, the app that made it |
//! | Revoke | `DELETE /v1/shares/{id}` | admins |
//! | Open | `GET /v1/shares/{id}:open` | anyone it's shared with (browser navigation) |
//! | Content | `GET /v1/shares/{id}:content` | the share token from `:open` |
//! | Respond | `POST /v1/shares/{id}:respond` `{"response": ...}` | the share token |
//! | Invite landing page | `GET /i/{invite}#<secret>` | anyone with the link |
//!
//! A guest's journey: they tap an invite link, land on `/i/{id}`, tap Open.
//! The page claims the invite with a cookie for this device and goes to the
//! share. `:open` checks the cookie, mints a short share token, and sends
//! the browser to the app's surface page on the app's own origin, with the
//! token after `#`. That page reads `:content` and can `:respond`.

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{Html, IntoResponse};
use homestead_core::share::Publish;
use homestead_core::{ids, Error, Principal, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use homebase_server::auth::{redirect, require, require_read, Auth};
use homebase_server::{ok_json, parse_json, ApiError, ApiResult, AppState, Hub};

fn strings(v: &Value, name: &str) -> Result<Vec<String>> {
    match v.get(name) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(x) => serde_json::from_value(x.clone())
            .map_err(|_| Error::invalid(format!("{name} must be a list of strings"))),
    }
}

/// `homestead.surfaces.publish(surface, {people, data, files, expire_time, share})`
pub fn publish_from_app(hub: &Hub, who: &Principal, surface: &str, opts: &Value) -> Result<Value> {
    let Principal::App { id, .. } = who else {
        return Err(Error::PermissionDenied("only apps publish shares".into()));
    };
    let files = strings(opts, "files")?;
    if !files.is_empty() && !who.can(homestead_core::Access::Read, "blobs") {
        return Err(Error::PermissionDenied(format!(
            "apps/{id} needs a blobs scope to share files"
        )));
    }
    for f in &files {
        let bid = f.strip_prefix("blobs/").unwrap_or(f);
        let blob = hub.store.blob(bid)?;
        if !who.can_see_owner(&blob.owner) {
            return Err(Error::NotFound(format!("{f} not found")));
        }
    }
    let share_id = opts
        .get("share")
        .and_then(Value::as_str)
        .map(|s| s.strip_prefix("shares/").unwrap_or(s).to_string());
    let share = hub.store.publish_share(Publish {
        app_id: id,
        surface,
        id: share_id.as_deref(),
        people: strings(opts, "people")?,
        data: opts.get("data").cloned().unwrap_or(Value::Null),
        files,
        expire_time: opts
            .get("expire_time")
            .and_then(Value::as_str)
            .map(str::to_string),
    })?;
    let mut out = serde_json::to_value(&share).map_err(|e| Error::Internal(e.to_string()))?;
    out["open_link"] = format!("{}/v1/{}:open", hub.origin(), share.path).into();
    Ok(out)
}

/// `homestead.surfaces.get(share)`: one of the app's own shares, with responses.
pub fn get_from_app(hub: &Hub, who: &Principal, share: &str) -> Result<Value> {
    let Principal::App { id, .. } = who else {
        return Err(Error::PermissionDenied(
            "only apps read their shares here".into(),
        ));
    };
    let sid = share.strip_prefix("shares/").unwrap_or(share);
    let s = hub.store.share(sid)?;
    if s.app != format!("apps/{id}") {
        return Err(Error::NotFound(format!("shares/{sid} not found")));
    }
    let mut out = serde_json::to_value(&s).map_err(|e| Error::Internal(e.to_string()))?;
    out["responses"] = serde_json::to_value(hub.store.share_responses(sid)?)
        .map_err(|e| Error::Internal(e.to_string()))?;
    Ok(out)
}

#[derive(Deserialize)]
pub struct ListQuery {
    person: Option<String>,
    app: Option<String>,
}

fn share_json(
    hub: &Hub,
    share: &homestead_core::share::Share,
    admin: bool,
) -> std::result::Result<Value, ApiError> {
    let app_id = share.app.strip_prefix("apps/").unwrap_or(&share.app);
    let manifest = hub.store.manifest(app_id)?;
    let display_name = manifest
        .as_ref()
        .and_then(|m| m.surfaces.iter().find(|s| s.id == share.surface))
        .map(|s| s.display_name.clone())
        .unwrap_or_else(|| share.surface.clone());
    let app_display_name = manifest
        .as_ref()
        .map(|m| m.display_name.clone())
        .or_else(|| hub.store.app(app_id).ok().map(|a| a.display_name))
        .unwrap_or_else(|| app_id.to_string());
    let open_link = format!("{}/v1/{}:open", hub.origin(), share.path);
    if admin {
        let mut out =
            serde_json::to_value(share).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        out["display_name"] = display_name.into();
        out["app_display_name"] = app_display_name.into();
        out["open_link"] = open_link.into();
        Ok(out)
    } else {
        let mut out = json!({
            "path": share.path,
            "id": share.id,
            "app": share.app,
            "app_display_name": app_display_name,
            "surface": share.surface,
            "display_name": display_name,
            "open_link": open_link,
            "update_time": share.update_time,
        });
        if let Some(exp) = &share.expire_time {
            out["expire_time"] = exp.clone().into();
        }
        Ok(out)
    }
}

pub async fn list(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListQuery>,
) -> ApiResult {
    let app = q
        .app
        .as_deref()
        .map(|a| a.strip_prefix("apps/").unwrap_or(a).to_string());
    if who.is_admin() {
        let shares = hub.store.shares(app.as_deref(), q.person.as_deref())?;
        let results: Vec<Value> = shares
            .iter()
            .map(|s| share_json(&hub, s, true))
            .collect::<std::result::Result<_, _>>()?;
        return ok_json(json!({"results": results}));
    }
    let Principal::Person { id, .. } = &who else {
        return Err(ApiError(Error::PermissionDenied(
            "only signed-in people can list shares".into(),
        )));
    };
    let me = format!("people/{id}");
    if let Some(person) = q.person.as_deref() {
        if person != me {
            return Err(ApiError(Error::PermissionDenied(
                "you can only list pages shared with you".into(),
            )));
        }
    }
    let shares = hub.store.shares(app.as_deref(), Some(&me))?;
    let results: Vec<Value> = shares
        .iter()
        .filter(|s| s.open_to(&me))
        .map(|s| share_json(&hub, s, false))
        .collect::<std::result::Result<_, _>>()?;
    ok_json(json!({"results": results}))
}

/// `GET /v1/shares/{id}`, `{id}:open` and `{id}:content`.
pub async fn get(
    State(hub): State<AppState>,
    Path(id_method): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    match id_method.split_once(':') {
        None => {
            let who = require_read(&hub, &headers)?;
            let share = hub.store.share(&id_method)?;
            let owner_app = matches!(
                &who,
                Principal::App { id, person, .. }
                    if share.app == format!("apps/{id}")
                        && !matches!(person, Some((_, homestead_core::Role::Guest)))
            );
            if !who.is_admin() && !owner_app {
                return Err(ApiError(Error::NotFound(format!(
                    "shares/{id_method} not found"
                ))));
            }
            let mut out = serde_json::to_value(&share)
                .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
            out["open_link"] = format!("{}/v1/{}:open", hub.origin(), share.path).into();
            out["responses"] = serde_json::to_value(hub.store.share_responses(&id_method)?)
                .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
            ok_json(out)
        }
        Some((id, "open")) => open(&hub, &headers, id),
        Some((id, "content")) => content(&hub, &headers, id),
        Some((_, other)) => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
    }
}

fn open(hub: &Hub, headers: &HeaderMap, id: &str) -> ApiResult {
    let who = match require_read(hub, headers) {
        Ok(who) => who,
        Err(ApiError(Error::Unauthenticated(_)))
            if homebase_server::auth::prefers_html_redirect(headers) =>
        {
            ids::validate(id)?;
            return homebase_server::auth::sign_in_redirect(hub, &format!("/v1/shares/{id}:open"));
        }
        Err(e) => return Err(e),
    };
    let Principal::Person { id: person, .. } = &who else {
        return Err(ApiError(Error::PermissionDenied(
            "open shares from a signed-in device".into(),
        )));
    };
    let share = hub.store.share(id)?;
    let person_path = format!("people/{person}");
    if !share.open_to(&person_path) {
        return Err(ApiError(Error::PermissionDenied(
            "this page isn't shared with you, or it has ended".into(),
        )));
    }
    let app_id = share.app.strip_prefix("apps/").unwrap_or(&share.app);
    let page = hub
        .store
        .manifest(app_id)?
        .and_then(|m| m.surfaces.into_iter().find(|s| s.id == share.surface))
        .map(|s| s.page)
        .ok_or_else(|| ApiError(Error::NotFound("that app no longer shows this page".into())))?;
    let token = hub.store.issue_share_token(id, &person_path)?;
    hub.store
        .log_auth(&person_path, "share.open", &share.path)?;
    redirect(&homebase_server::auth::app_entry_url(
        hub,
        headers,
        app_id,
        &format!("/{page}?share={id}"),
        &token.token,
        homestead_core::Store::SHARE_SECONDS as u64,
    ))
}

/// The caller may view this share: its guest token, someone it's shared
/// with, or an admin.
fn may_view(
    hub: &Hub,
    who: &Principal,
    id: &str,
) -> std::result::Result<homestead_core::share::Share, ApiError> {
    let share = hub.store.share(id)?;
    let ok = match who {
        Principal::Share { share: s, person } => {
            s == id && share.open_to(&format!("people/{person}"))
        }
        Principal::App {
            id: app,
            person: Some((p, _)),
            ..
        } => share.app == format!("apps/{app}") && share.open_to(&format!("people/{p}")),
        Principal::Person { id: p, .. } => who.is_admin() || share.open_to(&format!("people/{p}")),
        _ => false,
    };
    if ok {
        Ok(share)
    } else {
        Err(ApiError(Error::NotFound(format!("shares/{id} not found"))))
    }
}

fn content(hub: &Hub, headers: &HeaderMap, id: &str) -> ApiResult {
    let who = require_read(hub, headers)?;
    let share = may_view(hub, &who, id)?;
    let app_id = share.app.strip_prefix("apps/").unwrap_or(&share.app);
    let surface = hub
        .store
        .manifest(app_id)?
        .and_then(|m| m.surfaces.into_iter().find(|s| s.id == share.surface));
    let me = who.path();
    let mine = hub
        .store
        .share_responses(id)?
        .into_iter()
        .find(|r| r.person == me)
        .map(|r| r.response);
    ok_json(json!({
        "path": share.path,
        "surface": share.surface,
        "display_name": surface.map(|s| s.display_name),
        "homestead": hub.store.setting("homestead_name")?,
        "data": share.data,
        "files": share.files,
        "my_response": mine,
        "update_time": share.update_time,
    }))
}

pub async fn revoke(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    hub.store.revoke_share(&id)?;
    hub.store
        .log_auth(&who.path(), "share.revoke", &format!("shares/{id}"))?;
    ok_json(json!({}))
}

/// `POST /v1/shares/{id}:respond`.
pub async fn method(
    State(hub): State<AppState>,
    Path(id_method): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let who = require(&hub, &headers)?;
    let body = parse_json(&body)?;
    match id_method.split_once(':') {
        Some((id, "respond")) => {
            may_view(&hub, &who, id)?;
            let response = body
                .get("response")
                .cloned()
                .ok_or_else(|| ApiError(Error::invalid("response is required")))?;
            ok_json(hub.store.respond_to_share(id, &who.path(), &response)?)
        }
        _ => Err(ApiError(Error::NotFound(format!(
            "no method at shares/{id_method}"
        )))),
    }
}

/// Whether a share token may download this file.
pub fn share_allows_file(hub: &Hub, who: &Principal, blob_path: &str) -> bool {
    let Principal::Share { share, person } = who else {
        return false;
    };
    hub.store.share(share).is_ok_and(|s| {
        s.open_to(&format!("people/{person}")) && s.files.iter().any(|f| f == blob_path)
    })
}

const LANDING: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>You're invited</title>
<style>
  body { margin: 0; font: 18px/1.5 -apple-system, system-ui, sans-serif; background: #F6F7F4; color: #1C2328; }
  main { max-width: 28rem; margin: 18vh auto; padding: 0 1.5rem; text-align: center; }
  h1 { font-size: 1.6rem; margin: 0 0 .5rem; }
  p { color: #4A535C; margin: 0 0 2rem; }
  button { font: inherit; font-weight: 600; color: #fff; background: __ACCENT__; border: 0; border-radius: 12px; padding: 1rem 2.5rem; min-height: 56px; cursor: pointer; }
  #msg { margin-top: 1.5rem; min-height: 1.5em; }
</style>
</head>
<body>
<main>
  <h1>__EMBLEM__ __HOMESTEAD__ invited you</h1>
  <p>Tap the button to open it on this device. You won't need a password.</p>
  <button id="open" type="button">Open</button>
  <div id="msg" role="status"></div>
</main>
<script nonce="__NONCE__">
  const storageKey = "homestead.invite.__INVITE__";
  let secret = location.hash.slice(1);
  try {
    if (secret) sessionStorage.setItem(storageKey, secret);
    else secret = sessionStorage.getItem(storageKey) || "";
  } catch {}
  // Works under a path prefix too, as in a sandbox (/sandboxes/sb…/i/…).
  const base = location.pathname.replace(/\/i\/[^/]+$/, "");
  if (location.hash) history.replaceState(null, "", location.pathname);
  const msg = document.getElementById("msg");
  document.getElementById("open").addEventListener("click", async () => {
    msg.textContent = "Opening…";
    const device = /iPad/.test(navigator.userAgent) ? "iPad" : /iPhone/.test(navigator.userAgent) ? "iPhone"
      : /Android/.test(navigator.userAgent) ? "Android phone" : "Web browser";
    const res = await fetch(base + "/v1/invites/__INVITE__:claim", {
      method: "POST",
      headers: { "content-type": "application/json", "x-homestead-request": "1" },
      body: JSON.stringify({ secret, device_name: device, set_cookie: true }),
    });
    const body = await res.json().catch(() => ({}));
    if (!res.ok) { msg.textContent = body.detail || "This link no longer works. Ask your family for a new one."; return; }
    try { sessionStorage.removeItem(storageKey); } catch {}
    if (body.share) { location.href = base + "/v1/" + body.share + ":open"; } else { msg.textContent = "Opening your Homestead…"; location.href = (base || "") + "/"; }
  });
</script>
</body>
</html>
"#;

fn escape_html(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '&' => "&amp;".to_string(),
            '"' => "&quot;".to_string(),
            '\'' => "&#39;".to_string(),
            c => c.to_string(),
        })
        .collect()
}

/// The page an invite link opens. Claiming waits for a real tap, so link
/// previews in messaging apps can't use up the invite.
pub async fn landing(
    State(hub): State<AppState>,
    Path(invite): Path<String>,
) -> axum::response::Response {
    if ids::validate(&invite).is_err() {
        return ApiError(Error::NotFound("no such invite".into())).into_response();
    }
    let nonce = ids::random(24);
    let name = hub
        .store
        .setting("homestead_name")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Your family".into());
    let escaped_home = escape_html(&name);
    let emblem = hub
        .store
        .homestead_emblem()
        .unwrap_or(homestead_core::DEFAULT_EMBLEM);
    let accent = hub
        .store
        .homestead_accent_color()
        .unwrap_or(homestead_core::DEFAULT_ACCENT_COLOR);

    let html = LANDING
        .replace("__EMBLEM__", emblem)
        .replace("__ACCENT__", accent)
        .replace("__HOMESTEAD__", &escaped_home)
        .replace("__NONCE__", &nonce)
        .replace("__INVITE__", &invite);

    let mut res = Html(html).into_response();
    let h = res.headers_mut();
    let csp = format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; connect-src 'self'; \
         frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
    );
    if let Ok(v) = HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

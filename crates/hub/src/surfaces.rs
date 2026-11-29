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

use crate::auth::{redirect, require, require_read, Auth};
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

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
        Err(ApiError(Error::Unauthenticated(_))) if crate::auth::prefers_html_redirect(headers) => {
            ids::validate(id)?;
            return crate::auth::sign_in_redirect(hub, &format!("/v1/shares/{id}:open"));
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
    redirect(&crate::auth::app_entry_url(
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
    let body = crate::parse_json(&body)?;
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

const APP_LANDING: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Open __APP_NAME__</title>
<style>
  body { margin: 0; font: 18px/1.5 -apple-system, system-ui, sans-serif; background: #F6F7F4; color: #1C2328; }
  main { max-width: 28rem; margin: 14vh auto; padding: 0 1.5rem; text-align: center; }
  h1 { font-size: 1.6rem; margin: 0 0 .5rem; }
  p { color: #4A535C; margin: 0 0 1.75rem; }
  .actions { display: flex; flex-direction: column; gap: .75rem; align-items: center; }
  button, a.btn { display: inline-flex; align-items: center; justify-content: center; box-sizing: border-box; width: 100%; max-width: 20rem; font: inherit; font-weight: 600; text-decoration: none; border-radius: 12px; padding: .95rem 1.75rem; min-height: 54px; cursor: pointer; }
  .primary { color: #fff; background: __ACCENT__; border: 0; }
  .secondary { color: #1C2328; background: #fff; border: 1px solid #D3D8D3; }
  .ghost { color: #4A535C; background: transparent; border: 0; font-size: .95rem; font-weight: 500; min-height: 40px; padding: .5rem 1rem; }
  .hidden { display: none !important; }
  #msg { margin-top: 1.25rem; min-height: 1.5em; font-size: .95rem; color: #4A535C; }
</style>
</head>
<body>
<main>
  <h1>__EMBLEM__ __HOMESTEAD__ invited you to __APP_NAME__</h1>
  <p>Open this invite in the __APP_NAME__ app to connect on this device. You won't need a password.</p>
  <div class="actions">
    <button id="open-app" class="primary hidden" type="button">Open in __APP_NAME__</button>
    <a id="store-link" class="secondary hidden" rel="noopener noreferrer">Get __APP_NAME__</a>
    <button id="copy-link" class="secondary" type="button">Copy invite link</button>
    <button id="open-web" class="ghost hidden" type="button">Open in browser instead</button>
  </div>
  <div id="msg" role="status"></div>
</main>
<script nonce="__NONCE__">
  const cfg = __APP_CFG__;
  const storageKey = "homestead.invite.__INVITE__";
  let secret = location.hash.slice(1);
  try {
    if (secret) sessionStorage.setItem(storageKey, secret);
    else secret = sessionStorage.getItem(storageKey) || "";
  } catch {}
  const base = location.pathname.replace(/(?:\/apps\/[^/]+)?\/i\/[^/]+$/, "");
  if (location.hash) history.replaceState(null, "", location.pathname);
  const fullLink = location.origin + base + "/i/__INVITE__" + (secret ? "#" + secret : "");
  const msg = document.getElementById("msg");

  const openAppBtn = document.getElementById("open-app");
  const copyBtn = document.getElementById("copy-link");
  const storeLink = document.getElementById("store-link");
  const openWebBtn = document.getElementById("open-web");

  if (cfg.url_scheme) {
    openAppBtn.classList.remove("hidden");
    openAppBtn.addEventListener("click", () => {
      if (!secret) {
        msg.textContent = "This invite link is missing its secret. Ask your family to resend the full link.";
        return;
      }
      msg.textContent = "Opening " + cfg.app_name + "…";
      location.href = cfg.url_scheme + ":/invite?url=" + encodeURIComponent(fullLink);
    });
  } else {
    copyBtn.classList.remove("secondary");
    copyBtn.classList.add("primary");
  }

  const ua = navigator.userAgent || "";
  const isIos = /iPhone|iPad|iPod/.test(ua);
  const isAndroid = /Android/.test(ua);
  const storeUrl = isIos ? (cfg.ios_store_url || cfg.android_store_url)
    : isAndroid ? (cfg.android_store_url || cfg.ios_store_url)
    : (cfg.ios_store_url || cfg.android_store_url);
  if (storeUrl) {
    storeLink.href = storeUrl;
    storeLink.classList.remove("hidden");
  }

  copyBtn.addEventListener("click", async () => {
    if (!secret) {
      msg.textContent = "This invite link is missing its secret. Ask your family to resend the full link.";
      return;
    }
    try {
      await navigator.clipboard.writeText(fullLink);
      msg.textContent = "Invite link copied — paste it in " + cfg.app_name + " to connect.";
    } catch {
      msg.textContent = "Copy the link from your message and paste it into " + cfg.app_name + ".";
    }
  });

  if (cfg.has_web_pages) {
    openWebBtn.classList.remove("hidden");
    openWebBtn.addEventListener("click", async () => {
      msg.textContent = "Opening…";
      const device = /iPad/.test(ua) ? "iPad" : /iPhone/.test(ua) ? "iPhone"
        : /Android/.test(ua) ? "Android phone" : "Web browser";
      const res = await fetch(base + "/v1/invites/__INVITE__:claim", {
        method: "POST",
        headers: { "content-type": "application/json", "x-homestead-request": "1" },
        body: JSON.stringify({ secret, device_name: device, set_cookie: true }),
      });
      const body = await res.json().catch(() => ({}));
      if (!res.ok) { msg.textContent = body.detail || "This link no longer works. Ask your family for a new one."; return; }
      try { sessionStorage.removeItem(storageKey); } catch {}
      if (body.share) { location.href = base + "/v1/" + body.share + ":open"; } else { location.href = (base || "") + "/"; }
    });
  }
</script>
</body>
</html>
"##;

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

fn render_invite_landing(
    hub: &Hub,
    invite: &str,
    expected_app_id: Option<&str>,
) -> axum::response::Response {
    if ids::validate(invite).is_err() {
        return ApiError(Error::NotFound("no such invite".into())).into_response();
    }
    if let Some(aid) = expected_app_id {
        if ids::validate(aid).is_err() {
            return ApiError(Error::NotFound("no such invite".into())).into_response();
        }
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

    let landing_info = hub.store.invite_landing_info(invite).ok().flatten();
    let app_handoff = landing_info.filter(|info| match (&info.app_id, expected_app_id) {
        (Some(actual), Some(expected)) => actual == expected,
        (Some(_), None) => true,
        _ => false,
    });

    let html = if let Some(info) = app_handoff {
        let app_name = info
            .app_display_name
            .unwrap_or_else(|| "the app".to_string());
        let escaped_app = escape_html(&app_name);
        let nl = info.native_links.unwrap_or_default();
        let cfg_json = json!({
            "app_name": app_name,
            "url_scheme": nl.url_scheme,
            "ios_store_url": nl.ios_store_url,
            "android_store_url": nl.android_store_url,
            "has_web_pages": info.has_web_pages,
        })
        .to_string()
        .replace('<', "\\u003c");
        APP_LANDING
            .replace("__EMBLEM__", emblem)
            .replace("__ACCENT__", accent)
            .replace("__HOMESTEAD__", &escaped_home)
            .replace("__APP_NAME__", &escaped_app)
            .replace("__APP_CFG__", &cfg_json)
            .replace("__NONCE__", &nonce)
            .replace("__INVITE__", invite)
    } else {
        LANDING
            .replace("__EMBLEM__", emblem)
            .replace("__ACCENT__", accent)
            .replace("__HOMESTEAD__", &escaped_home)
            .replace("__NONCE__", &nonce)
            .replace("__INVITE__", invite)
    };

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

/// The page an invite link opens. Claiming waits for a real tap, so link
/// previews in messaging apps can't use up the invite.
pub async fn landing(
    State(hub): State<AppState>,
    Path(invite): Path<String>,
) -> axum::response::Response {
    render_invite_landing(&hub, &invite, None)
}

/// App-specific invite landing route (`GET /apps/{app_id}/i/{invite}#<secret>`),
/// giving iOS Universal Links and Android App Links an unambiguous per-app path
/// when multiple native apps are connected to the same Homestead.
pub async fn app_invite_landing(
    State(hub): State<AppState>,
    Path((app_id, invite)): Path<(String, String)>,
) -> axum::response::Response {
    render_invite_landing(&hub, &invite, Some(&app_id))
}

/// `GET /.well-known/apple-app-site-association` for iOS Universal Links.
///
/// Only active (approved or installed) apps with `native_links.ios_app_id` are
/// published. When one iOS app is active, it claims both `/apps/{app_id}/i/*`
/// and `/i/*`; when multiple iOS apps are active, each claims its unambiguous
/// `/apps/{app_id}/i/*` prefix.
pub async fn apple_app_site_association(State(hub): State<AppState>) -> axum::response::Response {
    let entries: Vec<(String, String)> = hub
        .store
        .all_active_native_links()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(app_id, cfg)| cfg.ios_app_id.map(|ios| (app_id, ios)))
        .collect();
    let single_app = entries.len() == 1;
    let details: Vec<Value> = entries
        .into_iter()
        .map(|(app_id, ios_app_id)| {
            let mut components = vec![json!({
                "/": format!("/apps/{app_id}/i/*"),
                "comment": "App-scoped Homestead invite links",
            })];
            if single_app {
                components.push(json!({
                    "/": "/i/*",
                    "comment": "Homestead invite links",
                }));
            }
            json!({
                "appIDs": [ios_app_id],
                "components": components,
            })
        })
        .collect();
    let body = json!({
        "applinks": {
            "details": details,
        }
    });
    let mut res = axum::Json(body).into_response();
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    res
}

/// `GET /.well-known/assetlinks.json` for Android App Links.
///
/// Only active (approved or installed) apps with both `android_package` and
/// `android_sha256_cert_fingerprints` are published.
pub async fn android_asset_links(State(hub): State<AppState>) -> axum::response::Response {
    let statements: Vec<Value> = hub
        .store
        .all_active_native_links()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(_app_id, cfg)| {
            let pkg = cfg.android_package?;
            if cfg.android_sha256_cert_fingerprints.is_empty() {
                return None;
            }
            Some(json!({
                "relation": ["delegate_permission/common.handle_all_urls"],
                "target": {
                    "namespace": "android_app",
                    "package_name": pkg,
                    "sha256_cert_fingerprints": cfg.android_sha256_cert_fingerprints,
                }
            }))
        })
        .collect();
    let mut res = axum::Json(statements).into_response();
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    res
}

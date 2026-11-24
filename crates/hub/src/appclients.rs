//! Fetching connected apps' descriptions (Client ID Metadata Documents),
//! and the admins' side of approving apps for the household.
//!
//! The hub fetches a URL an outsider chose, from inside the family's
//! network, so it's careful: HTTPS only, public addresses only (checked
//! when connecting, so a name can't be switched to a private address after
//! the check), no redirects, five seconds, 16 KB.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::time::Duration;

use axum::extract::{Path, State};
use homestead_core::bindings::CollectionResolution;
use homestead_core::{Error, Principal};
use serde_json::{json, Value};

use crate::auth::{Auth, Hub};
use crate::{ok_json, ApiError, ApiResult, AppState};

const MAX_BYTES: u64 = 16 * 1024;
/// A day: apps can change their names and addresses.
const REFETCH_SECONDS: i64 = 24 * 3600;

/// True for addresses on the public internet.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (64..128).contains(&o[1])) // carrier-grade NAT
                || o[0] >= 224)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let s = v6.segments();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80) // link local
        }
    }
}

struct PublicOnly;

impl ureq::Resolver for PublicOnly {
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        let addrs: Vec<SocketAddr> = netloc
            .to_socket_addrs()?
            .filter(|a| is_public(a.ip()))
            .collect();
        if addrs.is_empty() {
            return Err(std::io::Error::other(
                "the app's address isn't on the public internet",
            ));
        }
        Ok(addrs)
    }
}

/// Fetches and checks an app's description, if it's due.
pub fn refresh_document(hub: &Hub, client_id: &str) -> Result<(), Error> {
    let local = hub.local_app_documents();
    let ok_scheme =
        client_id.starts_with("https://") || (local && client_id.starts_with("http://127.0.0.1:"));
    if !ok_scheme {
        return Err(Error::invalid("an app's client_id address must use https"));
    }
    if let Some(t) = hub.store.document_fetch_time(client_id)? {
        if t > homestead_core::timefmt::after(-REFETCH_SECONDS) {
            return Ok(());
        }
    }
    let mut builder = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(5))
        .redirects(0)
        .user_agent("Homestead");
    if !local {
        builder = builder.resolver(PublicOnly);
    }
    let res = builder
        .build()
        .get(client_id)
        .set("accept", "application/json")
        .call()
        .map_err(|e| {
            Error::invalid(format!(
                "couldn't read the app's description at {client_id}: {e}"
            ))
        })?;
    let mut body = Vec::new();
    use std::io::Read;
    res.into_reader()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|e| Error::invalid(format!("couldn't read the app's description: {e}")))?;
    if body.len() as u64 > MAX_BYTES {
        return Err(Error::invalid("the app's description is too big"));
    }
    let doc = homestead_core::connect::parse_document(client_id, &body)?;
    hub.store.save_document_client(&doc)
}

/// `GET /v1/app-approvals`: apps and their standing with the household.
pub async fn list(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    ok_json(json!({"results": hub.store.app_approvals(None)?}))
}

/// `POST /v1/app-approvals/{key}:approve` or `:decline`.
pub async fn decide(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(key_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let (key, approve) = match key_method.split_once(':') {
        Some((k, "approve")) => (k, true),
        Some((k, "decline")) => (k, false),
        _ => {
            return Err(ApiError(Error::NotFound(format!(
                "no method at app-approvals/{key_method}"
            ))))
        }
    };
    let body: Value = if body.is_empty() {
        json!({})
    } else {
        crate::parse_json(&body)?
    };
    let resolutions: HashMap<String, CollectionResolution> =
        match body.get("collection_resolutions") {
            None | Some(Value::Null) => HashMap::new(),
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
                ApiError(Error::invalid(format!(
                    "invalid collection_resolutions: {e}"
                )))
            })?,
        };
    ok_json(
        hub.store
            .decide_app_with_resolutions(key, approve, &who.path(), &resolutions)?,
    )
}

/// For `sessions/current`: a connected app's standing, so it can say it's
/// waiting for an admin.
pub fn standing(hub: &Hub, who: &Principal) -> Option<Value> {
    let Principal::App {
        id,
        person: Some(_),
        ..
    } = who
    else {
        return None;
    };
    let a = hub.store.app_approval(id).ok()??;
    Some(json!({
        "state": a.state,
        "requested_scopes": a.scopes,
        "approved_scopes": a.approved_scopes,
    }))
}

/// Tells admins someone is waiting on them.
pub fn tell_admins_waiting(hub: &Hub, person: &str, app: &str) {
    crate::proposals::tell_admins(
        hub,
        &format!(
            "{} wants to use {app} with the family's records. Approve it under Apps.",
            person.trim_start_matches("people/")
        ),
    );
}

/// `GET /v1/homestead:connectCode`: the address phones should use, as a QR
/// code to scan. Phones need the front door: on this computer's own
/// address they can't reach the Homestead, or use passkeys.
pub async fn connect_code(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    if !matches!(who, Principal::Person { .. }) {
        return Err(ApiError(Error::PermissionDenied(
            "sign in to your Homestead first".into(),
        )));
    }
    let url = hub.origin().to_string();
    let reachable = url.starts_with("https://");
    let code = qrcode::QrCode::new(url.as_bytes())
        .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    let svg = code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(220, 220)
        .quiet_zone(true)
        .build();
    let mut out = json!({"url": url, "phones_can_reach": reachable, "svg": svg});
    if let Some(lan_url) = hub.lan_origin() {
        out["lan_url"] = lan_url.clone().into();
        if let Ok(lan_code) = qrcode::QrCode::new(lan_url.as_bytes()) {
            let lan_svg = lan_code
                .render::<qrcode::render::svg::Color>()
                .min_dimensions(220, 220)
                .quiet_zone(true)
                .build();
            out["lan_svg"] = lan_svg.into();
        }
    }
    if let Some(lan_ip_url) = hub.lan_ip_origin() {
        out["lan_ip_url"] = lan_ip_url.clone().into();
        if let Ok(lan_code) = qrcode::QrCode::new(lan_ip_url.as_bytes()) {
            let lan_svg = lan_code
                .render::<qrcode::render::svg::Color>()
                .min_dimensions(220, 220)
                .quiet_zone(true)
                .build();
            out["lan_ip_svg"] = lan_svg.into();
        }
    }
    ok_json(out)
}

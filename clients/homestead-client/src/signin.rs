//! Connecting: OAuth with PKCE through the system browser.

use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::Digest;

use crate::http::{encode, Session};
use crate::{homestead_address, invalid, Homestead, HomesteadError, Result, Status};

const PENDING_KEY: &str = "homestead.pending";

/// A sign-in in progress. Kept in secure storage: the app may be stopped
/// while the person is in the browser.
#[derive(Serialize, Deserialize)]
struct Pending {
    hub: String,
    client_id: String,
    verifier: String,
    state: String,
}

fn random() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn query_params(url: &str) -> Vec<(String, String)> {
    let query = url.split('#').next().unwrap_or("");
    let Some((_, query)) = query.split_once('?') else {
        return vec![];
    };
    query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => match u8::from_str_radix(&s[i + 1..i + 3], 16) {
                Ok(v) => {
                    out.push(v);
                    i += 2;
                }
                Err(_) => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn start(h: &Homestead, address: &str) -> Result<String> {
    let hub = homestead_address(address.to_string())?;
    let meta = h
        .http
        .get_public(&format!("{hub}/.well-known/oauth-authorization-server"))
        .map_err(|e| match e {
            HomesteadError::Refused { .. } => invalid(format!("{hub} isn't a Homestead")),
            other => other,
        })?;
    if meta["issuer"].as_str() != Some(hub.as_str()) {
        return Err(invalid(format!("{hub} isn't a Homestead")));
    }
    let authorize = meta["authorization_endpoint"]
        .as_str()
        .ok_or_else(|| invalid(format!("{hub} isn't a Homestead")))?;
    let client_id = if h.config.client_id.is_empty() {
        register(h, &hub, meta["registration_endpoint"].as_str())?
    } else {
        h.config.client_id.clone()
    };
    let verifier = random();
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()));
    let state = random();
    let url = format!(
        "{authorize}?response_type=code&client_id={}&redirect_uri={}&scope={}&code_challenge={challenge}&code_challenge_method=S256&state={state}",
        encode(&client_id),
        encode(&h.config.redirect_uri),
        encode(&h.config.scopes.join(" ")),
    );
    let pending = Pending {
        hub,
        client_id,
        verifier,
        state,
    };
    h.http.secrets().set(
        PENDING_KEY.into(),
        serde_json::to_string(&pending).expect("json"),
    );
    Ok(url)
}

/// Apps register themselves dynamically with the Homestead (no website needed),
/// once per Homestead, including their declared schema.
fn register(h: &Homestead, hub: &str, endpoint: Option<&str>) -> Result<String> {
    let key = format!("homestead.client.{hub}");
    if let Some(id) = h.http.secrets().get(key.clone()) {
        return Ok(id);
    }
    let endpoint = endpoint.ok_or_else(|| invalid("this Homestead doesn't let apps register"))?;
    let collections = crate::parse_collections(&h.config.collections_json)?;
    let access = crate::parse_access_policy(&h.config.access_policy_json)?;
    let native_links = crate::parse_native_links(&h.config.native_links_json)?;
    let mut body = json!({
        "client_name": h.config.client_name,
        "redirect_uris": [h.config.redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "token_endpoint_auth_method": "none",
        "scopes": h.config.scopes,
    });
    if h.config.schema_version > 0 || !collections.is_empty() {
        body["schema_version"] = json!(h.config.schema_version.max(1));
        body["collections"] = serde_json::Value::Array(collections);
    }
    if let Some(acc) = access {
        body["access"] = acc;
    }
    if let Some(nl) = native_links {
        body["native_links"] = nl;
    }
    let v = h.http.post_public(endpoint, &body)?;
    let id = v["client_id"]
        .as_str()
        .ok_or_else(|| invalid("registering came back without a client id"))?
        .to_string();
    h.http.secrets().set(key, id.clone());
    Ok(id)
}

pub(crate) fn finish(h: &Homestead, callback: &str) -> Result<()> {
    if !callback.starts_with(&h.config.redirect_uri) {
        return Err(invalid("that isn't this app's sign-in address"));
    }
    let pending: Pending = h
        .http
        .secrets()
        .get(PENDING_KEY.into())
        .and_then(|p| serde_json::from_str(&p).ok())
        .ok_or_else(|| invalid("no sign-in was started; start again"))?;
    let params = query_params(callback);
    let get = |k: &str| {
        params
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    };
    if get("state") != Some(pending.state.as_str()) {
        return Err(invalid(
            "that sign-in was for a different request; start again",
        ));
    }
    h.http.secrets().remove(PENDING_KEY.into());
    if let Some(err) = get("error") {
        return Err(HomesteadError::Refused {
            status: 403,
            detail: match err {
                "access_denied" => "you chose not to connect".into(),
                other => format!(
                    "sign-in failed: {}",
                    get("error_description").unwrap_or(other)
                ),
            },
        });
    }
    if get("iss").is_some_and(|iss| iss != pending.hub) {
        return Err(invalid("sign-in came back from a different Homestead"));
    }
    let code = get("code").ok_or_else(|| invalid("sign-in came back without a code"))?;
    let v = h.http.post_form(
        &format!("{}/oauth/token", pending.hub),
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", &pending.client_id),
            ("redirect_uri", &h.config.redirect_uri),
            ("code_verifier", &pending.verifier),
        ],
    )?;
    let session = Session {
        hub: pending.hub.clone(),
        client_id: pending.client_id,
        access: v["access_token"].as_str().unwrap_or_default().to_string(),
        refresh: v["refresh_token"].as_str().unwrap_or_default().to_string(),
    };
    if session.access.is_empty() || session.refresh.is_empty() {
        return Err(invalid("sign-in came back without tokens"));
    }
    // A different Homestead's copy doesn't belong here.
    h.cache.reset_for(&pending.hub)?;
    h.http.save(&session);
    // Best-effort automatic mTLS device enrollment when signing in locally.
    ensure_client_cert(h);
    Ok(())
}

fn parse_direct_invite_link(raw: &str) -> Result<crate::ParsedInviteLink> {
    let trimmed = raw.trim();
    let Some((before_frag, raw_secret)) = trimmed.split_once('#') else {
        return Err(invalid("that invite link is missing its secret"));
    };
    let secret = raw_secret.trim();
    if secret.is_empty() {
        return Err(invalid("that invite link is missing its secret"));
    }
    let Some((before_i, after_i)) = before_frag.split_once("/i/") else {
        return Err(invalid("that doesn't look like a Homestead invite link"));
    };
    let invite_id = after_i
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if invite_id.is_empty() {
        return Err(invalid("that invite link is missing its invite id"));
    }
    let (origin_part, app_id) = if let Some((orig, aid)) = before_i.rsplit_once("/apps/") {
        let aid = aid.trim();
        if aid.is_empty() || aid.contains('/') || aid.contains('?') {
            return Err(invalid("that doesn't look like a Homestead invite link"));
        }
        (orig, Some(aid.to_string()))
    } else {
        (before_i, None)
    };
    let homestead = homestead_address(origin_part.to_string())?;
    Ok(crate::ParsedInviteLink {
        homestead,
        invite_id: invite_id.to_string(),
        app_id,
        secret: secret.to_string(),
    })
}

/// Parses a Homestead invite link in any of the three supported formats:
/// - `https://your-homestead/i/{id}#{secret}`
/// - `https://your-homestead/apps/{app_id}/i/{id}#{secret}`
/// - `<scheme>:/invite?url=<encoded_invite_url>` (handoff from `/i/{id}`)
pub(crate) fn parse_invite_link(invite_url: &str) -> Result<crate::ParsedInviteLink> {
    let trimmed = invite_url.trim();
    if trimmed.is_empty() {
        return Err(invalid("that doesn't look like a Homestead invite link"));
    }
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        // Custom-scheme browser-to-app handoff: `<scheme>:/invite?url=...`
        if let Some((scheme, rest)) = trimmed.split_once(':') {
            let looks_like_scheme = !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".+-".contains(c));
            if looks_like_scheme && (rest.starts_with("/invite?") || rest.starts_with("//invite?")) {
                let params = query_params(trimmed);
                if let Some((_, inner)) = params.iter().find(|(k, _)| k == "url") {
                    let inner = inner.trim();
                    if inner.starts_with("http://") || inner.starts_with("https://") {
                        return parse_direct_invite_link(inner);
                    }
                }
                return Err(invalid("that handoff link is missing its invite url"));
            }
        }
    }
    parse_direct_invite_link(trimmed)
}

fn generate_device_csr() -> Option<(rcgen::KeyPair, String)> {
    let key = rcgen::KeyPair::generate().ok()?;
    let params = rcgen::CertificateParams::new(Vec::<String>::new()).ok()?;
    let csr = params.serialize_request(&key).ok()?;
    let csr_pem = csr.pem().ok()?;
    Some((key, csr_pem))
}

/// Connects a native app directly using an app-scoped invite URL
/// (`https://your-homestead/i/{id}#{secret}`,
/// `https://your-homestead/apps/{app_id}/i/{id}#{secret}`, or a
/// `<scheme>:/invite?url=...` handoff URL from `/i/{id}`).
pub(crate) fn claim_app_invite(
    h: &Homestead,
    invite_url: &str,
    device_name: Option<&str>,
) -> Result<()> {
    let parsed = parse_invite_link(invite_url)?;
    let hub = parsed.homestead;
    let invite_id = parsed.invite_id;
    let mut body = json!({ "secret": parsed.secret });
    if let Some(dn) = device_name.map(str::trim).filter(|s| !s.is_empty()) {
        body["device_name"] = dn.into();
    }
    if !h.config.client_id.trim().is_empty() {
        body["client_id"] = h.config.client_id.trim().into();
    }
    let generated_csr = generate_device_csr();
    if let Some((_, ref csr_pem)) = generated_csr {
        body["csr_pem"] = csr_pem.clone().into();
    }
    let v = h
        .http
        .post_public(&format!("{hub}/v1/invites/{invite_id}:claimForApp"), &body)?;
    let session = Session {
        hub: hub.clone(),
        client_id: v["client_id"].as_str().unwrap_or_default().to_string(),
        access: v["access_token"].as_str().unwrap_or_default().to_string(),
        refresh: v["refresh_token"].as_str().unwrap_or_default().to_string(),
    };
    if session.access.is_empty() || session.refresh.is_empty() || session.client_id.is_empty() {
        return Err(invalid("claiming the invite came back without tokens"));
    }
    h.cache.reset_for(&hub)?;
    if let Some(app_id) = v["app"].as_str().and_then(|a| a.strip_prefix("apps/")) {
        let _ = h.cache.set_meta("app_id", app_id);
        let _ = h.cache.set_meta("app_id_hub", &hub);
    }
    h.http.save(&session);
    if let (Some((key, _)), Some(cert_pem)) = (
        generated_csr,
        v["cert_pem"].as_str().filter(|s| !s.is_empty()),
    ) {
        let expire_time = v["client_cert"]["expire_time"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        h.http.save_mtls(&crate::http::MtlsIdentity {
            cert_pem: cert_pem.to_string(),
            key_pem: key.serialize_pem(),
            expire_time,
        });
    } else {
        ensure_client_cert(h);
    }
    let _ = h.refresh_permissions();
    Ok(())
}

/// Best-effort automatic mTLS client-certificate enrollment.
///
/// Generates a fresh keypair locally (private key never leaves this device),
/// sends a CSR to `POST /v1/sessions/current:issueClientCert`, and stores the
/// signed leaf cert in `SecureStore` so future remote connections through an
/// mTLS-protected front door authenticate seamlessly.
///
/// Silently no-ops if a cert is already stored, if the app is still pending
/// admin approval, or if the caller is currently reaching the hub remotely.
pub(crate) fn ensure_client_cert(h: &Homestead) {
    if h.http.mtls_identity().is_some() {
        return;
    }
    let Ok(key) = rcgen::KeyPair::generate() else {
        return;
    };
    let Ok(params) = rcgen::CertificateParams::new(Vec::<String>::new()) else {
        return;
    };
    let Ok(csr) = params.serialize_request(&key) else {
        return;
    };
    let Ok(csr_pem) = csr.pem() else {
        return;
    };
    let body = json!({
        "csr_pem": csr_pem,
        "label": h.config.client_name,
    });
    let Ok(resp) = h
        .http
        .call("POST", "v1/sessions/current:issueClientCert", Some(&body), &[])
    else {
        return;
    };
    let Some(cert_pem) = resp["cert_pem"].as_str().filter(|s| !s.is_empty()) else {
        return;
    };
    let expire_time = resp["cert"]["expire_time"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    h.http.save_mtls(&crate::http::MtlsIdentity {
        cert_pem: cert_pem.to_string(),
        key_pem: key.serialize_pem(),
        expire_time,
    });
}

pub(crate) fn status(h: &Homestead) -> Status {
    let Some(s) = h.http.session() else {
        return Status::SignedOut;
    };
    let v = match h.http.call("GET", "v1/sessions/current", None, &[]) {
        Ok(v) => v,
        Err(HomesteadError::SignedOut { .. }) => {
            let _ = h.cache.clear_all();
            return Status::SignedOut;
        }
        Err(_) => return Status::Unreachable { homestead: s.hub },
    };
    if let Some(app_id) = v["principal"]
        .as_str()
        .and_then(|p| p.strip_prefix("apps/"))
        .filter(|id| !id.is_empty())
    {
        let _ = h.cache.set_meta("app_id", app_id);
        let _ = h.cache.set_meta("app_id_hub", &s.hub);
    }
    if let Some(role) = v["acting_for_role"].as_str() {
        let _ = h.cache.set_meta("acting_for_role", role);
    }
    let person = v["acting_for"].as_str().unwrap_or_default().to_string();
    let scopes: Vec<String> = v["scopes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect();
    let approval_state = v["household_approval"]["state"].as_str();
    if approval_state == Some("declined") {
        return Status::Declined {
            homestead: s.hub,
            person,
        };
    }
    let has_all = h.config.scopes.iter().all(|w| scopes.contains(w));
    let approved = approval_state == Some("approved")
        || has_all
        || (approval_state.is_none() && !scopes.is_empty());
    if approved {
        ensure_client_cert(h);
        return Status::Connected {
            homestead: s.hub,
            person,
            scopes,
        };
    }
    Status::WaitingForAdmin {
        homestead: s.hub,
        person,
    }
}

pub(crate) fn sign_out(h: &Homestead) {
    if let Some(s) = h.http.session() {
        let _ = h.http.post_form(
            &format!("{}/oauth/revoke", s.hub),
            &[("token", &s.refresh), ("client_id", &s.client_id)],
        );
    }
    h.http.clear();
    h.http.secrets().remove(PENDING_KEY.into());
    let _ = h.cache.clear_all();
}

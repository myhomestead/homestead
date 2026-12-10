//! Generic BYO OAuth 2.0 + PKCE loopback flow and serialized token refresh for
//! one-way ingestion pipelines (e.g., Gmail, Outlook, Google Drive, Strava).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::{Path, State};
use base64::Engine;
use homestead_core::ingest::{SourceAuthSpec, SourceSecretsPatch};
use homestead_core::{Error, Result};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

static REFRESH_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

#[derive(Debug, Clone, Serialize)]
pub struct PipelineOAuthAttempt {
    pub attempt_id: String,
    /// `"pending" | "completed" | "failed"`
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
}

/// Hub-scoped OAuth attempt tracker keyed by `pipeline_id`.
#[derive(Default)]
pub struct SourceOAuthState {
    attempts: Mutex<HashMap<String, PipelineOAuthAttempt>>,
    /// Tests-only override map rewriting an HTTPS origin (`https://oauth2.googleapis.com`)
    /// to a local mock server base (`http://127.0.0.1:<port>`).
    pub(crate) token_url_overrides: Mutex<HashMap<String, String>>,
}

impl SourceOAuthState {
    pub fn set_test_url_override(&self, from_origin: impl Into<String>, to_base: impl Into<String>) {
        self.token_url_overrides
            .lock()
            .expect("oauth override lock")
            .insert(
                from_origin.into().trim_end_matches('/').to_string(),
                to_base.into().trim_end_matches('/').to_string(),
            );
    }

    pub(crate) fn rewrite_url(&self, raw: &str) -> String {
        let map = self
            .token_url_overrides
            .lock()
            .expect("oauth override lock");
        for (from, to) in map.iter() {
            if let Some(rest) = raw.strip_prefix(from) {
                return format!("{to}{rest}");
            }
        }
        raw.to_string()
    }

    fn set_attempt(&self, pipeline_id: &str, attempt: PipelineOAuthAttempt) {
        self.attempts
            .lock()
            .expect("oauth attempts lock")
            .insert(pipeline_id.to_string(), attempt);
    }

    fn get_attempt(&self, pipeline_id: &str) -> Option<PipelineOAuthAttempt> {
        self.attempts
            .lock()
            .expect("oauth attempts lock")
            .get(pipeline_id)
            .cloned()
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn urldecode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn parse_query_params(raw_query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw_query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(urldecode(k), urldecode(v));
        }
    }
    map
}

fn exchange_token_blocking(
    token_url: &str,
    form: &[(&str, &str)],
) -> Result<(String, Option<String>, Option<i64>)> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .build();
    let resp = agent
        .post(token_url)
        .set("Accept", "application/json")
        .send_form(form)
        .map_err(|e| Error::FailedPrecondition(format!("OAuth token exchange failed: {e}")))?;
    let val: Value = resp
        .into_json()
        .map_err(|e| Error::FailedPrecondition(format!("invalid OAuth token JSON: {e}")))?;
    let access = val
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::FailedPrecondition("OAuth response missing access_token".into()))?
        .to_string();
    let refresh = val
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let expires_in = val.get("expires_in").and_then(Value::as_i64);
    let expires_at = expires_in.map(|secs| now_unix() + secs.max(60));
    Ok((access, refresh, expires_at))
}

/// Ensures a valid OAuth2 access token for `pipeline_id`, refreshing via
/// `oauth_refresh_token` if missing or expiring within 60 seconds.
pub fn ensure_valid_access_token(
    hub: &Hub,
    pipeline_id: &str,
    auth: &SourceAuthSpec,
) -> Result<String> {
    let secrets = hub.store.source_secrets(pipeline_id);
    let now = now_unix();
    let still_fresh = secrets
        .oauth_access_token
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty())
        && secrets
            .oauth_expires_at
            .is_none_or(|exp| exp > now + 60);
    if still_fresh {
        return Ok(secrets.oauth_access_token.unwrap_or_default());
    }

    let _guard = REFRESH_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .expect("oauth refresh lock");

    // Re-check under lock in case another worker just refreshed.
    let secrets = hub.store.source_secrets(pipeline_id);
    let now = now_unix();
    if let Some(tok) = secrets.oauth_access_token.as_deref() {
        if !tok.trim().is_empty() && secrets.oauth_expires_at.is_none_or(|exp| exp > now + 60) {
            return Ok(tok.to_string());
        }
    }

    let refresh_token = secrets
        .oauth_refresh_token
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            Error::FailedPrecondition(
                "OAuth is not connected yet; sign in to connect this source".into(),
            )
        })?;
    let client_id = secrets
        .oauth_client_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            Error::FailedPrecondition("OAuth client_id is not configured for this pipeline".into())
        })?;
    let raw_token_url = auth
        .token_url
        .as_deref()
        .ok_or_else(|| Error::FailedPrecondition("source manifest missing auth.token_url".into()))?;
    let token_url = hub.source_oauth.rewrite_url(raw_token_url);

    let mut form: Vec<(&str, &str)> = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", client_id),
    ];
    if let Some(csec) = secrets
        .oauth_client_secret
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        form.push(("client_secret", csec));
    }

    let (access, new_refresh, expires_at) = exchange_token_blocking(&token_url, &form)?;
    hub.store.update_source_secrets(
        pipeline_id,
        SourceSecretsPatch {
            oauth_access_token: Some(Some(access.clone())),
            oauth_refresh_token: new_refresh.map(Some),
            oauth_expires_at: Some(expires_at),
            ..SourceSecretsPatch::default()
        },
    )?;
    Ok(access)
}

/// `POST /v1/pipelines/{id}:startOAuth` (admin only).
pub async fn start_oauth(
    hub: Arc<Hub>,
    pipeline_id: String,
) -> ApiResult {
    let pl = hub.store.pipeline(&pipeline_id)?;
    let src = hub.store.source(&pl.source_id)?;
    let auth = src
        .manifest
        .capabilities
        .auth
        .clone()
        .filter(|a| a.kind == "oauth2")
        .ok_or_else(|| {
            ApiError(Error::FailedPrecondition(
                "this source does not use OAuth2".into(),
            ))
        })?;
    let secrets = hub.store.source_secrets(&pipeline_id);
    let client_id = secrets
        .oauth_client_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            ApiError(Error::FailedPrecondition(
                "Save your OAuth Client ID (and Client Secret) first before connecting.".into(),
            ))
        })?;
    let client_secret = secrets.oauth_client_secret.clone();

    let authorize_base = auth
        .authorize_url
        .clone()
        .ok_or_else(|| ApiError(Error::FailedPrecondition("missing authorize_url".into())))?;
    let raw_token_url = auth
        .token_url
        .clone()
        .ok_or_else(|| ApiError(Error::FailedPrecondition("missing token_url".into())))?;
    let token_url = hub.source_oauth.rewrite_url(&raw_token_url);

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| ApiError(Error::Internal(format!("can't open OAuth callback port: {e}"))))?;
    let port = listener
        .local_addr()
        .map_err(|e| ApiError(Error::Internal(e.to_string())))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/oauth/callback");

    let state_token = homestead_core::ids::random(24);
    let verifier = homestead_core::ids::random(48);
    let challenge = pkce_challenge(&verifier);
    let attempt_id = homestead_core::ids::generate("oa");

    let mut params = vec![
        "response_type=code".to_string(),
        format!("client_id={}", urlencode(&client_id)),
        format!("redirect_uri={}", urlencode(&redirect_uri)),
        format!("state={}", urlencode(&state_token)),
        format!("code_challenge={}", urlencode(&challenge)),
        "code_challenge_method=S256".to_string(),
    ];
    if !auth.scopes.is_empty() {
        params.push(format!("scope={}", urlencode(&auth.scopes.join(" "))));
    }
    if auth.provider.as_deref() == Some("google") {
        params.push("access_type=offline".to_string());
        params.push("prompt=consent".to_string());
    }
    let sep = if authorize_base.contains('?') { '&' } else { '?' };
    let authorize_url = format!("{authorize_base}{sep}{}", params.join("&"));

    hub.source_oauth.set_attempt(
        &pipeline_id,
        PipelineOAuthAttempt {
            attempt_id: attempt_id.clone(),
            state: "pending".into(),
            error: None,
            account_label: None,
        },
    );

    let hub_bg = hub.clone();
    let pl_id_bg = pipeline_id.clone();
    let attempt_bg = attempt_id.clone();
    tokio::spawn(async move {
        let escape_html = |s: &str| -> String {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;")
                .replace('\'', "&#39;")
        };
        let reply_html = |title: &str, body: &str| -> String {
            let safe_title = escape_html(title);
            let safe_body = escape_html(body);
            let html = format!(
                "<!doctype html><html><head><meta charset='utf-8'><title>{safe_title}</title></head><body style='font-family:system-ui;max-width:460px;margin:64px auto;padding:24px'><h2>{safe_title}</h2><p>{safe_body}</p></body></html>"
            );
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                html.len()
            )
        };

        let deadline = tokio::time::Instant::now() + CALLBACK_TIMEOUT;
        let (mut stream, q) = loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                hub_bg.source_oauth.set_attempt(
                    &pl_id_bg,
                    PipelineOAuthAttempt {
                        attempt_id: attempt_bg,
                        state: "failed".into(),
                        error: Some("Sign-in timed out before completing.".into()),
                        account_label: None,
                    },
                );
                return;
            }
            let accepted = tokio::time::timeout(remaining, listener.accept()).await;
            let Ok(Ok((mut s, _))) = accepted else {
                hub_bg.source_oauth.set_attempt(
                    &pl_id_bg,
                    PipelineOAuthAttempt {
                        attempt_id: attempt_bg,
                        state: "failed".into(),
                        error: Some("Sign-in timed out before completing.".into()),
                        account_label: None,
                    },
                );
                return;
            };
            let mut buf = [0u8; 8192];
            let n = match tokio::time::timeout(Duration::from_secs(5), s.read(&mut buf)).await {
                Ok(Ok(n)) if n > 0 => n,
                _ => continue, // Ignore empty browser preconnects
            };
            let req_str = String::from_utf8_lossy(&buf[..n]);
            let req_line = req_str.lines().next().unwrap_or("");
            let target = req_line.split_whitespace().nth(1).unwrap_or("");
            let path = target.split('?').next().unwrap_or("");
            if path == "/favicon.ico" || (!path.is_empty() && path != "/oauth/callback") {
                let _ = s
                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                continue;
            }
            let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
            break (s, parse_query_params(query));
        };

        if let Some(err) = q.get("error") {
            let msg = q
                .get("error_description")
                .cloned()
                .unwrap_or_else(|| err.clone());
            let _ = stream
                .write_all(reply_html("Connection cancelled", &msg).as_bytes())
                .await;
            hub_bg.source_oauth.set_attempt(
                &pl_id_bg,
                PipelineOAuthAttempt {
                    attempt_id: attempt_bg,
                    state: "failed".into(),
                    error: Some(msg),
                    account_label: None,
                },
            );
            return;
        }

        if q.get("state").map(String::as_str) != Some(state_token.as_str()) {
            let _ = stream
                .write_all(reply_html("Invalid sign-in state", "Please start sign-in again from your Homestead.").as_bytes())
                .await;
            hub_bg.source_oauth.set_attempt(
                &pl_id_bg,
                PipelineOAuthAttempt {
                    attempt_id: attempt_bg,
                    state: "failed".into(),
                    error: Some("OAuth state mismatch".into()),
                    account_label: None,
                },
            );
            return;
        }

        let Some(code) = q.get("code").cloned() else {
            let _ = stream
                .write_all(reply_html("Missing authorization code", "Please try again.").as_bytes())
                .await;
            hub_bg.source_oauth.set_attempt(
                &pl_id_bg,
                PipelineOAuthAttempt {
                    attempt_id: attempt_bg,
                    state: "failed".into(),
                    error: Some("Missing authorization code".into()),
                    account_label: None,
                },
            );
            return;
        };

        let exchange = tokio::task::spawn_blocking(move || {
            let mut form: Vec<(&str, &str)> = vec![
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &redirect_uri),
                ("client_id", &client_id),
                ("code_verifier", &verifier),
            ];
            if let Some(ref csec) = client_secret {
                if !csec.trim().is_empty() {
                    form.push(("client_secret", csec.as_str()));
                }
            }
            exchange_token_blocking(&token_url, &form)
        })
        .await;

        match exchange {
            Ok(Ok((access, refresh, expires_at))) => {
                let save = hub_bg.store.update_source_secrets(
                    &pl_id_bg,
                    SourceSecretsPatch {
                        oauth_access_token: Some(Some(access)),
                        oauth_refresh_token: refresh.map(Some),
                        oauth_expires_at: Some(expires_at),
                        ..SourceSecretsPatch::default()
                    },
                );
                match save {
                    Ok(_) => {
                        let _ = stream
                            .write_all(
                                reply_html(
                                    "Connected to your Homestead",
                                    "You can close this tab and return to your Homestead.",
                                )
                                .as_bytes(),
                            )
                            .await;
                        hub_bg.source_oauth.set_attempt(
                            &pl_id_bg,
                            PipelineOAuthAttempt {
                                attempt_id: attempt_bg,
                                state: "completed".into(),
                                error: None,
                                account_label: None,
                            },
                        );
                    }
                    Err(e) => {
                        let _ = stream
                            .write_all(reply_html("Could not save credentials", &e.to_string()).as_bytes())
                            .await;
                        hub_bg.source_oauth.set_attempt(
                            &pl_id_bg,
                            PipelineOAuthAttempt {
                                attempt_id: attempt_bg,
                                state: "failed".into(),
                                error: Some(e.to_string()),
                                account_label: None,
                            },
                        );
                    }
                }
            }
            Ok(Err(e)) => {
                let _ = stream
                    .write_all(reply_html("Connection failed", &e.to_string()).as_bytes())
                    .await;
                hub_bg.source_oauth.set_attempt(
                    &pl_id_bg,
                    PipelineOAuthAttempt {
                        attempt_id: attempt_bg,
                        state: "failed".into(),
                        error: Some(e.to_string()),
                        account_label: None,
                    },
                );
            }
            Err(e) => {
                hub_bg.source_oauth.set_attempt(
                    &pl_id_bg,
                    PipelineOAuthAttempt {
                        attempt_id: attempt_bg,
                        state: "failed".into(),
                        error: Some(format!("OAuth worker failed: {e}")),
                        account_label: None,
                    },
                );
            }
        }
    });

    ok_json(json!({
        "attempt_id": attempt_id,
        "authorize_url": authorize_url,
        "redirect_uri": format!("http://127.0.0.1:{port}/oauth/callback"),
        "state": "pending",
    }))
}

/// `GET /v1/pipelines/{id}/oauth-status` (admin only).
pub async fn get_oauth_status(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(pipeline_id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    let _ = hub.store.pipeline(&pipeline_id)?;
    let auth_status = hub.store.source_auth_status(&pipeline_id);
    let attempt = hub.source_oauth.get_attempt(&pipeline_id);
    ok_json(json!({
        "auth_status": auth_status,
        "attempt": attempt,
    }))
}

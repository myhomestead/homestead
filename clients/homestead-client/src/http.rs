//! Calls to the Homestead, with the sign-in kept fresh.

use std::io::Read;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{HomesteadError, Result, SecureStore};

const SESSION_KEY: &str = "homestead.session";
const MTLS_KEY: &str = "homestead.mtls";

/// What's kept in secure storage while signed in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Session {
    pub hub: String,
    pub client_id: String,
    pub access: String,
    pub refresh: String,
}

/// Device client certificate + private key obtained during local sign-in, used
/// automatically when connecting through an mTLS-protected front door.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct MtlsIdentity {
    pub cert_pem: String,
    pub key_pem: String,
    pub expire_time: String,
}

struct Agents {
    agent: ureq::Agent,
    long: ureq::Agent,
}

fn build_tls_config(id: &MtlsIdentity) -> Option<Arc<rustls::ClientConfig>> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let chain: Vec<CertificateDer<'static>> =
        CertificateDer::pem_slice_iter(id.cert_pem.as_bytes())
            .collect::<std::result::Result<_, _>>()
            .ok()?;
    if chain.is_empty() {
        return None;
    }
    let key = PrivateKeyDer::from_pem_slice(id.key_pem.as_bytes()).ok()?;
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .ok()?
    .with_root_certificates(roots)
    .with_client_auth_cert(chain, key)
    .ok()?;
    Some(Arc::new(cfg))
}

fn build_agents(secrets: &dyn SecureStore) -> Agents {
    let tls_cfg = secrets
        .get(MTLS_KEY.into())
        .and_then(|s| serde_json::from_str::<MtlsIdentity>(&s).ok())
        .and_then(|id| build_tls_config(&id));
    let mut short_b = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .redirects(0);
    let mut long_b = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(70))
        .redirects(0);
    if let Some(cfg) = tls_cfg {
        short_b = short_b.tls_config(cfg.clone());
        long_b = long_b.tls_config(cfg);
    }
    Agents {
        agent: short_b.build(),
        long: long_b.build(),
    }
}

pub(crate) struct Http {
    agents: RwLock<Agents>,
    secrets: Arc<dyn SecureStore>,
    schema_version: u32,
    /// Held while refreshing: two refreshes at once would look like a
    /// stolen token, and end the connection.
    refreshing: Mutex<()>,
}

pub(crate) fn unreachable(hub: &str, e: impl std::fmt::Display) -> HomesteadError {
    HomesteadError::Unreachable {
        detail: format!("can't reach {hub}: {e}"),
    }
}

pub(crate) fn signed_out(detail: impl Into<String>) -> HomesteadError {
    HomesteadError::SignedOut {
        detail: detail.into(),
    }
}

/// The problem details' text, or the OAuth error's.
fn detail_of(v: &Value) -> String {
    v["detail"]
        .as_str()
        .or(v["error_description"].as_str())
        .or(v["title"].as_str())
        .or(v["error"].as_str())
        .unwrap_or("the Homestead said no")
        .to_string()
}

pub(crate) fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub(crate) fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

impl Http {
    pub fn new(secrets: Arc<dyn SecureStore>, schema_version: u32) -> Http {
        let agents = build_agents(secrets.as_ref());
        Http {
            agents: RwLock::new(agents),
            secrets,
            schema_version,
            refreshing: Mutex::new(()),
        }
    }

    fn agent(&self) -> ureq::Agent {
        self.agents
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .agent
            .clone()
    }

    fn long_agent(&self) -> ureq::Agent {
        self.agents
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .long
            .clone()
    }

    fn reload_tls(&self) {
        let next = build_agents(self.secrets.as_ref());
        *self.agents.write().unwrap_or_else(|e| e.into_inner()) = next;
    }

    pub fn mtls_identity(&self) -> Option<MtlsIdentity> {
        self.secrets
            .get(MTLS_KEY.into())
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn save_mtls(&self, id: &MtlsIdentity) {
        self.secrets
            .set(MTLS_KEY.into(), serde_json::to_string(id).expect("json"));
        self.reload_tls();
    }

    fn with_schema_header(&self, req: ureq::Request) -> ureq::Request {
        if self.schema_version > 0 {
            req.set("X-Homestead-Schema-Version", &self.schema_version.to_string())
        } else {
            req
        }
    }

    pub fn session(&self) -> Option<Session> {
        self.secrets
            .get(SESSION_KEY.into())
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn save(&self, s: &Session) {
        self.secrets
            .set(SESSION_KEY.into(), serde_json::to_string(s).expect("json"));
    }

    pub fn clear(&self) {
        self.secrets.remove(SESSION_KEY.into());
        self.secrets.remove(MTLS_KEY.into());
        self.reload_tls();
    }

    pub fn secrets(&self) -> &Arc<dyn SecureStore> {
        &self.secrets
    }

    /// An unauthenticated GET, for discovery.
    pub fn get_public(&self, url: &str) -> Result<Value> {
        match self.agent().get(url).call() {
            Ok(r) => r.into_json().map_err(|e| unreachable(url, e)),
            Err(ureq::Error::Status(code, r)) => {
                let v: Value = r.into_json().unwrap_or(Value::Null);
                Err(HomesteadError::Refused {
                    status: code,
                    detail: detail_of(&v),
                })
            }
            Err(e) => Err(unreachable(url, e)),
        }
    }

    /// An unauthenticated JSON POST (client registration).
    pub fn post_public(&self, url: &str, body: &Value) -> Result<Value> {
        match self.agent().post(url).send_json(body.clone()) {
            Ok(r) => r.into_json().map_err(|e| unreachable(url, e)),
            Err(ureq::Error::Status(code, r)) => {
                let v: Value = r.into_json().unwrap_or(Value::Null);
                Err(HomesteadError::Refused {
                    status: code,
                    detail: detail_of(&v),
                })
            }
            Err(e) => Err(unreachable(url, e)),
        }
    }

    /// A form POST to the token or revocation endpoint.
    pub fn post_form(&self, url: &str, pairs: &[(&str, &str)]) -> Result<Value> {
        match self
            .agent()
            .post(url)
            .set("content-type", "application/x-www-form-urlencoded")
            .send_string(&form(pairs))
        {
            Ok(r) => Ok(r.into_json().unwrap_or(Value::Null)),
            Err(ureq::Error::Status(code, r)) => {
                let v: Value = r.into_json().unwrap_or(Value::Null);
                Err(HomesteadError::Refused {
                    status: code,
                    detail: detail_of(&v),
                })
            }
            Err(e) => Err(unreachable(url, e)),
        }
    }

    /// Trades the refresh token for new tokens. If it's gone, signs out.
    fn refresh(&self, stale_access: &str) -> Result<Session> {
        let _g = self.refreshing.lock().unwrap_or_else(|e| e.into_inner());
        let s = self.session().ok_or_else(|| signed_out("not signed in"))?;
        if s.access != stale_access {
            return Ok(s); // another call already refreshed
        }
        match self.post_form(
            &format!("{}/oauth/token", s.hub),
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &s.refresh),
                ("client_id", &s.client_id),
            ],
        ) {
            Ok(v) => {
                let next = Session {
                    access: v["access_token"].as_str().unwrap_or_default().to_string(),
                    refresh: v["refresh_token"].as_str().unwrap_or_default().to_string(),
                    ..s
                };
                if next.access.is_empty() || next.refresh.is_empty() {
                    return Err(unreachable(&next.hub, "the sign-in came back empty"));
                }
                self.save(&next);
                Ok(next)
            }
            Err(HomesteadError::Refused { detail, .. }) => {
                self.clear();
                Err(signed_out(format!("signed out: {detail}")))
            }
            Err(e) => Err(e),
        }
    }

    /// Calls `{hub}/{path}` and returns the JSON body. Renews the access
    /// token once on a 401. `long` allows a held (`wait=`) request.
    pub fn call_with(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
        long: bool,
    ) -> Result<Value> {
        let mut s = self.session().ok_or_else(|| signed_out("not signed in"))?;
        for attempt in 0..2 {
            let url = format!("{}/{}", s.hub, path.trim_start_matches('/'));
            let agent = if long {
                self.long_agent()
            } else {
                self.agent()
            };
            let mut req = self.with_schema_header(
                agent
                    .request(method, &url)
                    .set("authorization", &format!("Bearer {}", s.access)),
            );
            for (k, v) in headers {
                req = req.set(k, v);
            }
            let res = match body {
                Some(b) => req.send_json(b.clone()),
                None => req.call(),
            };
            match res {
                Ok(r) => return Ok(r.into_json().unwrap_or(Value::Null)),
                Err(ureq::Error::Status(401, _)) if attempt == 0 => {
                    s = self.refresh(&s.access)?;
                }
                Err(ureq::Error::Status(401, _)) => {
                    self.clear();
                    return Err(signed_out("signed out: the Homestead ended this sign-in"));
                }
                Err(ureq::Error::Status(code, r)) => {
                    let v: Value = r.into_json().unwrap_or(Value::Null);
                    return Err(HomesteadError::Refused {
                        status: code,
                        detail: detail_of(&v),
                    });
                }
                Err(e) => return Err(unreachable(&s.hub, e)),
            }
        }
        unreachable!("returns within two attempts")
    }

    pub fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> Result<Value> {
        self.call_with(method, path, body, headers, false)
    }

    /// Uploads raw bytes to `{hub}/{path}` with `Content-Type` and returns the
    /// JSON response. Renews the access token once on a 401.
    pub fn upload_bytes(&self, path: &str, content_type: &str, data: &[u8]) -> Result<Value> {
        let mut s = self.session().ok_or_else(|| signed_out("not signed in"))?;
        for attempt in 0..2 {
            let url = format!("{}/{}", s.hub, path.trim_start_matches('/'));
            let req = self
                .with_schema_header(
                    self.agent()
                        .post(&url)
                        .set("authorization", &format!("Bearer {}", s.access)),
                )
                .set("content-type", content_type);
            match req.send_bytes(data) {
                Ok(r) => return r.into_json().map_err(|e| unreachable(&s.hub, e)),
                Err(ureq::Error::Status(401, _)) if attempt == 0 => {
                    s = self.refresh(&s.access)?;
                }
                Err(ureq::Error::Status(401, _)) => {
                    self.clear();
                    return Err(signed_out("signed out: the Homestead ended this sign-in"));
                }
                Err(ureq::Error::Status(code, r)) => {
                    let v: Value = r.into_json().unwrap_or(Value::Null);
                    return Err(HomesteadError::Refused {
                        status: code,
                        detail: detail_of(&v),
                    });
                }
                Err(e) => return Err(unreachable(&s.hub, e)),
            }
        }
        unreachable!("returns within two attempts")
    }

    /// Downloads raw bytes from `{hub}/{path}`. Renews the access token once on
    /// a 401.
    pub fn download_bytes(&self, path: &str) -> Result<Vec<u8>> {
        let mut s = self.session().ok_or_else(|| signed_out("not signed in"))?;
        for attempt in 0..2 {
            let url = format!("{}/{}", s.hub, path.trim_start_matches('/'));
            let req = self.with_schema_header(
                self.agent()
                    .get(&url)
                    .set("authorization", &format!("Bearer {}", s.access)),
            );
            match req.call() {
                Ok(r) => {
                    let mut buf = Vec::new();
                    r.into_reader()
                        .read_to_end(&mut buf)
                        .map_err(|e| unreachable(&s.hub, e))?;
                    return Ok(buf);
                }
                Err(ureq::Error::Status(401, _)) if attempt == 0 => {
                    s = self.refresh(&s.access)?;
                }
                Err(ureq::Error::Status(401, _)) => {
                    self.clear();
                    return Err(signed_out("signed out: the Homestead ended this sign-in"));
                }
                Err(ureq::Error::Status(code, r)) => {
                    let v: Value = r.into_json().unwrap_or(Value::Null);
                    return Err(HomesteadError::Refused {
                        status: code,
                        detail: detail_of(&v),
                    });
                }
                Err(e) => return Err(unreachable(&s.hub, e)),
            }
        }
        unreachable!("returns within two attempts")
    }

    /// Sends a JSON POST expecting `text/event-stream` using the long-timeout
    /// client (`long`), with single 401 refresh retry and `X-Homestead-Schema-Version`.
    /// Dispatches each complete SSE `(event_name, data)` frame to `on_event`.
    pub fn post_sse_long(
        &self,
        path: &str,
        body: &Value,
        on_event: &mut dyn FnMut(&str, &str) -> Result<()>,
    ) -> Result<()> {
        use std::io::{BufRead, BufReader};

        let mut s = self.session().ok_or_else(|| signed_out("not signed in"))?;
        for attempt in 0..2 {
            let url = format!("{}/{}", s.hub, path.trim_start_matches('/'));
            let req = self
                .with_schema_header(
                    self.long_agent()
                        .post(&url)
                        .set("authorization", &format!("Bearer {}", s.access)),
                )
                .set("accept", "text/event-stream");
            match req.send_json(body.clone()) {
                Ok(r) => {
                    let mut reader = BufReader::new(r.into_reader());
                    let mut line = String::new();
                    let mut event_name = String::new();
                    let mut data_lines: Vec<String> = Vec::new();

                    let flush = |event_name: &mut String,
                                 data_lines: &mut Vec<String>,
                                 on_event: &mut dyn FnMut(&str, &str) -> Result<()>|
                     -> Result<()> {
                        if data_lines.is_empty() && event_name.is_empty() {
                            return Ok(());
                        }
                        let evt = if event_name.is_empty() {
                            "message".to_string()
                        } else {
                            std::mem::take(event_name)
                        };
                        let data = data_lines.join("\n");
                        data_lines.clear();
                        if !data.is_empty() {
                            on_event(&evt, &data)?;
                        }
                        Ok(())
                    };

                    loop {
                        line.clear();
                        let n = reader
                            .read_line(&mut line)
                            .map_err(|e| unreachable(&s.hub, e))?;
                        if n == 0 {
                            break;
                        }
                        let trimmed = line.trim_end_matches(['\r', '\n']);
                        if trimmed.is_empty() {
                            flush(&mut event_name, &mut data_lines, on_event)?;
                            continue;
                        }
                        if trimmed.starts_with(':') {
                            continue;
                        }
                        if let Some((field, raw_val)) = trimmed.split_once(':') {
                            let val = raw_val.strip_prefix(' ').unwrap_or(raw_val);
                            match field {
                                "event" => event_name = val.to_string(),
                                "data" => data_lines.push(val.to_string()),
                                _ => {}
                            }
                        }
                    }
                    flush(&mut event_name, &mut data_lines, on_event)?;
                    return Ok(());
                }
                Err(ureq::Error::Status(401, _)) if attempt == 0 => {
                    s = self.refresh(&s.access)?;
                }
                Err(ureq::Error::Status(401, _)) => {
                    self.clear();
                    return Err(signed_out("signed out: the Homestead ended this sign-in"));
                }
                Err(ureq::Error::Status(code, r)) => {
                    let v: Value = r.into_json().unwrap_or(Value::Null);
                    return Err(HomesteadError::Refused {
                        status: code,
                        detail: detail_of(&v),
                    });
                }
                Err(e) => return Err(unreachable(&s.hub, e)),
            }
        }
        unreachable!("returns within two attempts")
    }
}

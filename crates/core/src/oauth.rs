//! OAuth 2.1 for MCP agents and the `homestead` CLI.
//!
//! The hub is both the authorization server and the resource server. A
//! client registers itself (RFC 7591), sends a person to the hub's approval
//! page with PKCE (S256 only), and trades the code for an access token that
//! lasts an hour and a refresh token that rotates on every use and lapses
//! after 30 days unused. Reusing an old refresh token ends the connection,
//! since it means a copy leaked.
//!
//! Each approval makes one **connection** backed by an agent app with the
//! approved builder and/or per-collection assistant scopes.

use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::hash_secret;
use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS oauth_clients (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    redirect_uris TEXT NOT NULL,
    create_time   TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS oauth_requests (
    id             TEXT PRIMARY KEY,
    client_id      TEXT NOT NULL,
    redirect_uri   TEXT NOT NULL,
    code_challenge TEXT NOT NULL,
    state          TEXT,
    scope          TEXT NOT NULL,
    create_time    TEXT NOT NULL,
    expire_time    TEXT NOT NULL,
    code_hash      TEXT,
    code_expire    TEXT,
    connection_id  TEXT,
    used           INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS agent_connections (
    id              TEXT PRIMARY KEY,
    client_id       TEXT NOT NULL,
    app_id          TEXT NOT NULL,
    person          TEXT NOT NULL,
    scope           TEXT NOT NULL,
    read_scopes     TEXT NOT NULL DEFAULT '[]',
    read_until      TEXT,
    propose_scopes  TEXT NOT NULL DEFAULT '[]',
    write_scopes    TEXT NOT NULL DEFAULT '[]',
    blobs_read      INTEGER NOT NULL DEFAULT 0,
    include_builder INTEGER NOT NULL DEFAULT 1,
    refresh_hash    TEXT,
    previous_hash   TEXT,
    refresh_expire  TEXT,
    create_time     TEXT NOT NULL,
    last_used_time  TEXT,
    revoke_time     TEXT
);
CREATE INDEX IF NOT EXISTS agent_connections_by_app ON agent_connections (app_id);
"#;

/// An access token lasts an hour.
pub const ACCESS_SECONDS: i64 = 3600;
/// A connection lapses after 30 days without a refresh.
pub const REFRESH_SECONDS: i64 = 30 * 24 * 3600;
/// A person has 10 minutes on the approval page, and the client 2 minutes
/// to trade the code.
const REQUEST_SECONDS: i64 = 600;
const CODE_SECONDS: i64 = 120;
/// The longest a person can let an agent read real data in one timed approval.
pub const MAX_READ_SECONDS: i64 = 24 * 3600;

/// What an approved builder agent may do by default: read collection schemas.
pub const BUILD_SCOPES: &[&str] = &["schema:read"];
/// The one OAuth scope clients ask for.
pub const SCOPE: &str = "build";

/// An OAuth error, as the token and authorization endpoints report it.
#[derive(Debug)]
pub struct OAuthError {
    pub error: &'static str,
    pub description: String,
}

fn oauth(error: &'static str, description: impl Into<String>) -> OAuthError {
    OAuthError {
        error,
        description: description.into(),
    }
}

impl From<Error> for OAuthError {
    fn from(e: Error) -> Self {
        oauth("server_error", e.to_string())
    }
}

impl From<rusqlite::Error> for OAuthError {
    fn from(e: rusqlite::Error) -> Self {
        oauth("server_error", e.to_string())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Client {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Tokens {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: i64,
    pub refresh_token: String,
    pub scope: String,
}

/// What the approval page shows.
#[derive(Debug, Clone, Serialize)]
pub struct Request {
    pub id: String,
    pub client_id: String,
    pub client_name: String,
    pub redirect_uri: String,
    /// Where the browser goes after approval: a host, or "this computer".
    pub redirect_host: String,
    pub loopback: bool,
    pub scope: String,
    pub expire_time: String,
    pub kind: &'static str,
}

/// Per-collection permission grants for a connected AI assistant.
#[derive(Debug, Clone, Default, serde::Deserialize, Serialize)]
pub struct AgentGrantSpec {
    /// Collections granted read-only access (`<c>:read`).
    #[serde(default)]
    pub read: Vec<String>,
    /// Collections granted propose-only access (`<c>:propose`, implies read; writes require human approval).
    #[serde(default)]
    pub propose: Vec<String>,
    /// Collections granted direct write access (`<c>:write`, implies read).
    #[serde(default)]
    pub write: Vec<String>,
    /// Whether `read_blob` (`blobs:read`) is enabled for this assistant.
    #[serde(default)]
    pub blobs_read: bool,
    /// Whether builder schema tools (`schema:read`) are enabled.
    #[serde(default = "default_true")]
    pub include_builder: bool,
    /// Optional time limit in seconds. `None` means persistent until disconnected.
    #[serde(default)]
    pub read_seconds: Option<i64>,
}

fn default_true() -> bool {
    true
}

struct ValidatedAgentGrants {
    read_scopes: Vec<String>,
    propose_scopes: Vec<String>,
    write_scopes: Vec<String>,
    read_until: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Connection {
    pub path: String,
    pub id: String,
    pub kind: String,
    pub client_name: String,
    pub app: String,
    pub person: String,
    pub read_scopes: Vec<String>,
    pub propose_scopes: Vec<String>,
    pub write_scopes: Vec<String>,
    pub blobs_read: bool,
    pub include_builder: bool,
    pub read_until: Option<String>,
    pub create_time: String,
    pub last_used_time: Option<String>,
}

type CodeRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    i64,
);
type RefreshRow = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Loopback redirect URIs (RFC 8252) or HTTPS redirect URIs, with no fragment.
pub(crate) fn redirect_ok(uri: &str) -> bool {
    if uri.contains('#') || uri.len() > 500 {
        return false;
    }
    if uri.starts_with("https://") {
        return uri.len() > "https://".len();
    }
    let Some(rest) = uri.strip_prefix("http://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    let host = host.rsplit_once(':').map_or(
        host,
        |(h, p)| if p.parse::<u16>().is_ok() { h } else { host },
    );
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// Extracts a normalized `scheme://host[:port]` origin from an `http` or `https` URI.
pub fn normalize_origin(uri: &str) -> Option<String> {
    let (scheme, rest) = uri.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty()
        || authority.contains('@')
        || authority.chars().any(char::is_whitespace)
    {
        return None;
    }
    Some(format!("{scheme}://{}", authority.to_ascii_lowercase()))
}

/// True when `origin` is a valid loopback origin (`http://localhost[:port]`,
/// `http://127.0.0.1[:port]`, or `http://[::1][:port]`).
pub fn is_loopback_origin(origin: &str) -> bool {
    let Some(norm) = normalize_origin(origin) else {
        return false;
    };
    let Some(authority) = norm.strip_prefix("http://") else {
        return false;
    };
    let host = if let Some(rest) = authority.strip_prefix("[::1]") {
        if rest.is_empty()
            || rest
                .strip_prefix(':')
                .is_some_and(|p| p.parse::<u16>().is_ok())
        {
            "[::1]"
        } else {
            return false;
        }
    } else {
        authority.rsplit_once(':').map_or(authority, |(h, p)| {
            if p.parse::<u16>().is_ok() {
                h
            } else {
                ""
            }
        })
    };
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

fn is_loopback(uri: &str) -> bool {
    uri.starts_with("http://")
}

fn parse_scope(scope: &str) -> std::result::Result<String, OAuthError> {
    let parts: Vec<&str> = scope.split_whitespace().collect();
    if parts.is_empty() || parts.iter().all(|&s| s == SCOPE) {
        return Ok(SCOPE.to_string());
    }
    Err(oauth(
        "invalid_scope",
        format!("only scope \"{SCOPE}\" is supported"),
    ))
}

fn host_of(uri: &str) -> String {
    uri.split("://")
        .nth(1)
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("")
        .to_string()
}

fn pkce_ok(challenge: &str) -> bool {
    (43..=128).contains(&challenge.len())
        && challenge
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._~".contains(c))
}

fn s256(verifier: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn secret(letter: char) -> String {
    format!("hs{letter}_{}", ids::random(32))
}

/// Builds `redirect_uri` plus query parameters.
pub fn redirect_with(uri: &str, params: &[(&str, &str)]) -> String {
    let enc = |s: &str| {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    let query: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{k}={}", enc(v)))
        .collect();
    let sep = if uri.contains('?') { '&' } else { '?' };
    format!("{uri}{sep}{}", query.join("&"))
}

impl Store {
    /// Dynamic client registration (RFC 7591). Clients are inert until a
    /// person approves one.
    pub fn register_client(
        &self,
        name: &str,
        redirect_uris: &[String],
    ) -> std::result::Result<Client, OAuthError> {
        let name = name.trim();
        let name = if name.is_empty() { "An agent" } else { name };
        if name.chars().count() > 80 {
            return Err(oauth("invalid_client_metadata", "client_name is too long"));
        }
        if redirect_uris.is_empty()
            || redirect_uris.len() > 5
            || !redirect_uris.iter().all(|u| redirect_ok(u))
        {
            return Err(oauth(
                "invalid_redirect_uri",
                "redirect_uris must be 1-5 https or loopback (http://localhost, http://127.0.0.1) addresses",
            ));
        }

        let id = format!("hoc_{}", ids::random(24));
        self.conn().execute(
            "INSERT INTO oauth_clients (id, name, redirect_uris, create_time)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                id,
                name,
                serde_json::to_string(redirect_uris).expect("json"),
                timefmt::now(),
            ],
        )?;
        Ok(Client {
            client_id: id,
            client_name: name.to_string(),
            redirect_uris: redirect_uris.to_vec(),
        })
    }

    pub fn oauth_client(&self, id: &str) -> Result<Option<Client>> {
        let row: Option<(String, String)> = self
            .conn()
            .query_row(
                "SELECT name, redirect_uris FROM oauth_clients WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.map(|(name, uris)| Client {
            client_id: id.to_string(),
            client_name: name,
            redirect_uris: serde_json::from_str(&uris).unwrap_or_default(),
        }))
    }

    /// True if `origin` matches a redirect URI of any currently active (approved,
    /// non-revoked) OAuth client connection.
    pub fn has_approved_oauth_origin(&self, origin: &str) -> Result<bool> {
        let Some(target) = normalize_origin(origin) else {
            return Ok(false);
        };
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT c.redirect_uris
             FROM oauth_clients c
             INNER JOIN agent_connections a ON a.client_id = c.id
             WHERE a.revoke_time IS NULL",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in rows {
            let raw = row?;
            let uris: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
            if uris
                .iter()
                .any(|u| normalize_origin(u).as_deref() == Some(target.as_str()))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Checks a client and its redirect URI. Until both check out, errors go
    /// to the person, never to the redirect URI.
    pub fn check_redirect(&self, client_id: &str, redirect_uri: &str) -> Result<Client> {
        let client = self.oauth_client(client_id)?.ok_or_else(|| {
            Error::invalid("this agent isn't registered with your Homestead; try connecting again")
        })?;
        if !client.redirect_uris.iter().any(|u| u == redirect_uri) {
            return Err(Error::invalid(
                "this sign-in link doesn't match what the agent registered",
            ));
        }
        Ok(client)
    }

    /// Starts an authorization request; the person approves it in the
    /// console. The client and redirect URI must already be checked.
    pub fn start_authorization(
        &self,
        client: &Client,
        redirect_uri: &str,
        code_challenge: &str,
        method: &str,
        state: Option<&str>,
        scope: Option<&str>,
    ) -> std::result::Result<String, OAuthError> {
        if method != "S256" {
            return Err(oauth(
                "invalid_request",
                "code_challenge_method must be S256",
            ));
        }
        if !pkce_ok(code_challenge) {
            return Err(oauth(
                "invalid_request",
                "code_challenge is missing or malformed",
            ));
        }
        let scope = parse_scope(scope.unwrap_or(SCOPE))?;
        let id = format!("ar{}", ids::random(20));
        self.conn().execute(
            "INSERT INTO oauth_requests (id, client_id, redirect_uri, code_challenge, state, scope, create_time, expire_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![id, client.client_id, redirect_uri, code_challenge, state, scope, timefmt::now(), timefmt::after(REQUEST_SECONDS)],
        )?;
        Ok(id)
    }

    pub fn authorization_request(&self, id: &str) -> Result<Request> {
        let row: Option<(String, String, String, String, Option<String>)> = self
            .conn()
            .query_row(
                "SELECT client_id, redirect_uri, scope, expire_time, code_hash FROM oauth_requests WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let (client_id, redirect_uri, scope, expire_time, code) = row.ok_or_else(|| {
            Error::NotFound("this sign-in request is gone; start again from the agent".into())
        })?;
        if code.is_some() || expire_time.as_str() <= timefmt::now().as_str() {
            return Err(Error::FailedPrecondition(
                "this sign-in request is used up or too old; start again from the agent".into(),
            ));
        }
        let client = self
            .oauth_client(&client_id)?
            .ok_or_else(|| Error::NotFound("that agent is gone".into()))?;
        Ok(Request {
            kind: "agent",
            id: id.to_string(),
            client_id,
            client_name: client.client_name,
            redirect_host: if is_loopback(&redirect_uri) {
                "this computer".into()
            } else {
                host_of(&redirect_uri)
            },
            loopback: is_loopback(&redirect_uri),
            redirect_uri,
            scope,
            expire_time,
        })
    }

    /// A person approves: makes the agent connection and returns where
    /// to send the browser, with the code.
    pub fn approve_authorization(
        &self,
        id: &str,
        person: &str,
        is_superuser: bool,
        read: &[String],
        read_seconds: i64,
        issuer: &str,
    ) -> Result<String> {
        let grants = AgentGrantSpec {
            read: read.to_vec(),
            propose: Vec::new(),
            write: Vec::new(),
            blobs_read: false,
            include_builder: true,
            read_seconds: if read.is_empty() {
                None
            } else {
                Some(read_seconds)
            },
        };
        self.approve_authorization_with_grants(id, person, is_superuser, &grants, issuer)
    }

    /// Approves an OAuth request with tiered per-collection assistant grants
    /// (persistent by default when `grants.read_seconds` is `None`).
    pub fn approve_authorization_with_grants(
        &self,
        id: &str,
        person: &str,
        is_superuser: bool,
        grants: &AgentGrantSpec,
        issuer: &str,
    ) -> Result<String> {
        let req = self.authorization_request(id)?;
        let validated = self.validate_agent_grants(is_superuser, grants)?;
        let base_scopes: Vec<String> = if grants.include_builder {
            BUILD_SCOPES.iter().map(|s| s.to_string()).collect()
        } else {
            Vec::new()
        };
        if base_scopes.is_empty()
            && validated.read_scopes.is_empty()
            && validated.propose_scopes.is_empty()
            && validated.write_scopes.is_empty()
            && !grants.blobs_read
        {
            return Err(Error::invalid(
                "grant at least one permission or enable app builder tools",
            ));
        }
        let app = self.create_agent_app(&ids::generate("ag"), &req.client_name, base_scopes)?;
        let conn_id = ids::generate("ac");
        let code = secret('c');
        {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO agent_connections
                    (id, client_id, app_id, person, scope, read_scopes, read_until, propose_scopes, write_scopes, blobs_read, include_builder, create_time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    conn_id,
                    req.client_id,
                    app.id,
                    person,
                    req.scope,
                    serde_json::to_string(&validated.read_scopes).expect("json"),
                    validated.read_until,
                    serde_json::to_string(&validated.propose_scopes).expect("json"),
                    serde_json::to_string(&validated.write_scopes).expect("json"),
                    i64::from(grants.blobs_read),
                    i64::from(grants.include_builder),
                    timefmt::now()
                ],
            )?;
            let changed = conn.execute(
                "UPDATE oauth_requests SET code_hash = ?2, code_expire = ?3, connection_id = ?4
                 WHERE id = ?1 AND code_hash IS NULL AND used = 0",
                params![id, hash_secret(&code), timefmt::after(CODE_SECONDS), conn_id],
            )?;
            if changed != 1 {
                return Err(Error::FailedPrecondition(
                    "this sign-in request was already decided".into(),
                ));
            }
        }
        self.log_auth(
            person,
            "agent.connect",
            &format!("agent-connections/{conn_id}"),
        )?;
        let state: Option<String> = self.conn().query_row(
            "SELECT state FROM oauth_requests WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        let mut params = vec![("code", code.as_str()), ("iss", issuer)];
        if let Some(s) = state.as_deref() {
            params.push(("state", s));
        }
        Ok(redirect_with(&req.redirect_uri, &params))
    }

    fn validate_agent_grants(
        &self,
        is_superuser: bool,
        grants: &AgentGrantSpec,
    ) -> Result<ValidatedAgentGrants> {
        let mut seen = std::collections::BTreeSet::new();
        let mut read_scopes = Vec::new();
        let mut propose_scopes = Vec::new();
        let mut write_scopes = Vec::new();

        for c in &grants.write {
            let coll = self.collection(c)?;
            if coll.name == "users" && !is_superuser {
                return Err(Error::PermissionDenied(
                    "only superusers can let an agent write users".into(),
                ));
            }
            if seen.insert(coll.name.clone()) {
                write_scopes.push(format!("{}:write", coll.name));
                read_scopes.push(format!("{}:read", coll.name));
            }
        }
        for c in &grants.propose {
            let coll = self.collection(c)?;
            if coll.name == "users" && !is_superuser {
                return Err(Error::PermissionDenied(
                    "only superusers can let an agent propose changes to users".into(),
                ));
            }
            if seen.insert(coll.name.clone()) {
                propose_scopes.push(format!("{}:propose", coll.name));
                read_scopes.push(format!("{}:read", coll.name));
            }
        }
        for c in &grants.read {
            let coll = self.collection(c)?;
            if coll.name == "users" && !is_superuser {
                return Err(Error::PermissionDenied(
                    "only superusers can let an agent read users".into(),
                ));
            }
            if seen.insert(coll.name.clone()) {
                read_scopes.push(format!("{}:read", coll.name));
            }
        }
        let read_until = match grants.read_seconds {
            Some(secs)
                if !read_scopes.is_empty()
                    || !propose_scopes.is_empty()
                    || !write_scopes.is_empty()
                    || grants.blobs_read =>
            {
                if !(60..=MAX_READ_SECONDS).contains(&secs) {
                    return Err(Error::invalid(
                        "read access lasts between a minute and a day",
                    ));
                }
                Some(timefmt::after(secs))
            }
            _ => None,
        };
        Ok(ValidatedAgentGrants {
            read_scopes,
            propose_scopes,
            write_scopes,
            read_until,
        })
    }

    /// Updates an active agent connection's persistent per-collection permissions
    /// without forcing the user to reconnect OAuth.
    pub fn update_agent_connection_grants(
        &self,
        id: &str,
        actor: &str,
        is_superuser: bool,
        grants: &AgentGrantSpec,
    ) -> Result<Connection> {
        let app_id: String = self
            .conn()
            .query_row(
                "SELECT app_id FROM agent_connections WHERE id = ?1 AND revoke_time IS NULL",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("agent-connections/{id} not found")))?;
        let validated = self.validate_agent_grants(is_superuser, grants)?;
        let base_scopes: Vec<String> = if grants.include_builder {
            BUILD_SCOPES.iter().map(|s| s.to_string()).collect()
        } else {
            Vec::new()
        };
        {
            let conn = self.conn();
            conn.execute(
                "UPDATE agent_connections
                 SET read_scopes = ?2, read_until = ?3, propose_scopes = ?4, write_scopes = ?5,
                     blobs_read = ?6, include_builder = ?7
                 WHERE id = ?1",
                params![
                    id,
                    serde_json::to_string(&validated.read_scopes).expect("json"),
                    validated.read_until,
                    serde_json::to_string(&validated.propose_scopes).expect("json"),
                    serde_json::to_string(&validated.write_scopes).expect("json"),
                    i64::from(grants.blobs_read),
                    i64::from(grants.include_builder),
                ],
            )?;
            conn.execute(
                "UPDATE apps SET scopes = ?2 WHERE id = ?1",
                params![app_id, serde_json::to_string(&base_scopes).expect("json")],
            )?;
        }
        self.log_auth(
            actor,
            "agent.permissions_update",
            &format!("agent-connections/{id}"),
        )?;
        self.agent_connections(None)?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| Error::NotFound(format!("agent-connections/{id} not found")))
    }

    /// A person says no: where to send the browser.
    pub fn deny_authorization(&self, id: &str, issuer: &str) -> Result<String> {
        let req = self.authorization_request(id)?;
        let state: Option<String> = self.conn().query_row(
            "SELECT state FROM oauth_requests WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        self.conn().execute(
            "UPDATE oauth_requests SET expire_time = ?2 WHERE id = ?1",
            params![id, timefmt::now()],
        )?;
        let mut params = vec![("error", "access_denied"), ("iss", issuer)];
        if let Some(s) = state.as_deref() {
            params.push(("state", s));
        }
        Ok(redirect_with(&req.redirect_uri, &params))
    }

    /// `grant_type=authorization_code`.
    pub fn exchange_code(
        &self,
        code: &str,
        client_id: &str,
        redirect_uri: &str,
        verifier: &str,
    ) -> std::result::Result<Tokens, OAuthError> {
        let bad = || oauth("invalid_grant", "the code is wrong, used or too old");
        let conn = self.conn();
        let row: Option<CodeRow> = conn
            .query_row(
                "SELECT id, client_id, redirect_uri, code_challenge, code_expire, connection_id, used
                 FROM oauth_requests WHERE code_hash = ?1",
                params![hash_secret(code)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
            )
            .optional()?;
        let (id, cid, ruri, challenge, expire, connection, used) = row.ok_or_else(bad)?;
        let connection = connection.ok_or_else(bad)?;
        if used != 0 {
            drop(conn);
            self.revoke_connection(&connection)?;
            return Err(bad());
        }
        let changed = conn.execute(
            "UPDATE oauth_requests SET used = 1 WHERE id = ?1 AND used = 0",
            params![id],
        )?;
        if changed != 1 {
            drop(conn);
            self.revoke_connection(&connection)?;
            return Err(bad());
        }
        if expire
            .as_deref()
            .is_none_or(|t| t <= timefmt::now().as_str())
            || cid != client_id
            || ruri != redirect_uri
        {
            return Err(bad());
        }
        if s256(verifier) != challenge {
            return Err(oauth("invalid_grant", "code_verifier doesn't match"));
        }
        Self::issue_agent_tokens_conn(&conn, &connection, None)
    }

    /// `grant_type=refresh_token`, rotating the refresh token atomically.
    pub fn refresh_agent(
        &self,
        refresh: &str,
        client_id: &str,
    ) -> std::result::Result<Tokens, OAuthError> {
        let hash = hash_secret(refresh);
        let bad = || {
            oauth(
                "invalid_grant",
                "this connection has ended; connect the agent again",
            )
        };
        let conn = self.conn();
        let row: Option<RefreshRow> = conn
            .query_row(
                "SELECT id, client_id, refresh_hash, previous_hash, refresh_expire, revoke_time FROM agent_connections
                 WHERE refresh_hash = ?1 OR previous_hash = ?1",
                params![hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()?;
        let (id, cid, current, _previous, expire, revoked) = row.ok_or_else(bad)?;
        if revoked.is_some()
            || cid != client_id
            || expire
                .as_deref()
                .is_none_or(|t| t <= timefmt::now().as_str())
        {
            return Err(bad());
        }
        if current.as_deref() != Some(hash.as_str()) {
            drop(conn);
            self.revoke_connection(&id)?;
            return Err(bad());
        }
        Self::issue_agent_tokens_conn(&conn, &id, Some(&hash))
    }

    fn issue_agent_tokens_conn(
        conn: &rusqlite::Connection,
        connection: &str,
        expected_refresh_hash: Option<&str>,
    ) -> std::result::Result<Tokens, OAuthError> {
        let (app_id, person, scope): (String, String, String) = conn
            .query_row(
                "SELECT app_id, person, scope FROM agent_connections WHERE id = ?1 AND revoke_time IS NULL",
                params![connection],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or_else(|| oauth("invalid_grant", "this connection has ended"))?;
        let refresh = secret('r');
        let rotated = match expected_refresh_hash {
            Some(expected) => conn.execute(
                "UPDATE agent_connections
                 SET previous_hash = refresh_hash, refresh_hash = ?2, refresh_expire = ?3, last_used_time = ?4
                 WHERE id = ?1 AND refresh_hash = ?5 AND revoke_time IS NULL",
                params![
                    connection,
                    hash_secret(&refresh),
                    timefmt::after(REFRESH_SECONDS),
                    timefmt::now(),
                    expected
                ],
            )?,
            None => conn.execute(
                "UPDATE agent_connections
                 SET previous_hash = refresh_hash, refresh_hash = ?2, refresh_expire = ?3, last_used_time = ?4
                 WHERE id = ?1 AND revoke_time IS NULL",
                params![
                    connection,
                    hash_secret(&refresh),
                    timefmt::after(REFRESH_SECONDS),
                    timefmt::now()
                ],
            )?,
        };
        if rotated != 1 {
            return Err(oauth(
                "invalid_grant",
                "this connection has ended; connect the agent again",
            ));
        }
        let principal = if person.starts_with("users/") {
            format!("apps/{app_id}@{person}")
        } else {
            format!("apps/{app_id}")
        };
        let access = crate::auth::issue_kind(conn, "agent", &principal, Some(ACCESS_SECONDS))?;
        conn.execute(
            "UPDATE tokens SET connection = ?2 WHERE hash = ?1",
            params![hash_secret(&access.token), connection],
        )?;
        Ok(Tokens {
            access_token: access.token,
            token_type: "Bearer",
            expires_in: ACCESS_SECONDS,
            refresh_token: refresh,
            scope,
        })
    }

    /// Ends a connection: its tokens stop working and its agent app goes.
    pub fn revoke_connection(&self, id: &str) -> Result<()> {
        let app: Option<String> = self
            .conn()
            .query_row(
                "SELECT app_id FROM agent_connections WHERE id = ?1 AND revoke_time IS NULL",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(app) = app else {
            return Err(Error::NotFound(format!("agent-connections/{id} not found")));
        };
        let now = timefmt::now();
        self.conn().execute(
            "UPDATE agent_connections SET revoke_time = ?2, refresh_hash = NULL, previous_hash = NULL WHERE id = ?1",
            params![id, now],
        )?;
        self.conn().execute(
            "UPDATE tokens SET revoke_time = ?2 WHERE connection = ?1 AND revoke_time IS NULL",
            params![id, now],
        )?;
        self.conn().execute(
            "UPDATE client_certs SET revoke_time = ?2 WHERE connection_id = ?1 AND revoke_time IS NULL",
            params![id, now],
        )?;
        let _ = self.delete_app(&app);
        Ok(())
    }

    /// RFC 7009: revoke by access or refresh token. Unknown tokens are fine.
    pub fn revoke_agent_token(&self, token: &str) -> Result<()> {
        let hash = hash_secret(token);
        let by_refresh: Option<String> = self
            .conn()
            .query_row(
                "SELECT id FROM agent_connections WHERE (refresh_hash = ?1 OR previous_hash = ?1) AND revoke_time IS NULL",
                params![hash],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = by_refresh {
            return self.revoke_connection(&id);
        }
        let by_access: Option<String> = self
            .conn()
            .query_row(
                "SELECT connection FROM tokens WHERE hash = ?1 AND kind = 'agent'",
                params![hash],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if let Some(id) = by_access {
            return self.revoke_connection(&id).or(Ok(()));
        }
        let principal: Option<String> = self
            .conn()
            .query_row(
                "SELECT principal FROM tokens WHERE hash = ?1 AND kind = 'agent'",
                params![hash],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(app) = principal.as_deref().and_then(|p| p.strip_prefix("apps/")) {
            let id: Option<String> = self
                .conn()
                .query_row(
                    "SELECT id FROM agent_connections WHERE app_id = ?1 AND revoke_time IS NULL",
                    params![app],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(id) = id {
                return self.revoke_connection(&id);
            }
        }
        Ok(())
    }

    /// Connections still in force: everyone's, or one person's.
    pub fn agent_connections(&self, person: Option<&str>) -> Result<Vec<Connection>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT c.id, c.app_id, c.person, c.read_scopes, c.read_until, c.create_time, c.last_used_time, a.display_name,
                    c.propose_scopes, c.write_scopes, c.blobs_read, c.include_builder
             FROM agent_connections c JOIN apps a ON a.id = c.app_id AND a.delete_time IS NULL
             WHERE c.revoke_time IS NULL AND (?1 IS NULL OR c.person = ?1)
               AND c.refresh_expire > ?2
             ORDER BY c.create_time DESC",
        )?;
        let rows = stmt.query_map(params![person, timefmt::now()], |r| {
            let id: String = r.get(0)?;
            let scopes: String = r.get(3)?;
            let propose_raw: String = r.get(8)?;
            let write_raw: String = r.get(9)?;
            let blobs_read: i64 = r.get(10)?;
            let include_builder: i64 = r.get(11)?;
            Ok(Connection {
                path: format!("agent-connections/{id}"),
                id,
                kind: "agent".into(),
                app: format!("apps/{}", r.get::<_, String>(1)?),
                person: r.get(2)?,
                read_scopes: serde_json::from_str(&scopes).unwrap_or_default(),
                propose_scopes: serde_json::from_str(&propose_raw).unwrap_or_default(),
                write_scopes: serde_json::from_str(&write_raw).unwrap_or_default(),
                blobs_read: blobs_read != 0,
                include_builder: include_builder != 0,
                read_until: r.get(4)?,
                create_time: r.get(5)?,
                last_used_time: r.get(6)?,
                client_name: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn agent_connection_owner(&self, id: &str) -> Result<String> {
        self.conn()
            .query_row(
                "SELECT person FROM agent_connections WHERE id = ?1 AND revoke_time IS NULL",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("agent-connections/{id} not found")))
    }

    /// True if `app_id` belongs to an OAuth agent connection.
    pub fn is_agent_connection(&self, app_id: &str) -> Result<bool> {
        let found: i64 = self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_connections WHERE app_id = ?1)",
            params![app_id],
            |r| r.get(0),
        )?;
        Ok(found != 0)
    }
}

/// Assistant data scopes an agent holds right now (either persistent with
/// `read_until IS NULL`, or within an unexpired timed window).
pub(crate) fn temporary_scopes(conn: &rusqlite::Connection, app: &str) -> Result<Vec<String>> {
    let row: Option<(String, Option<String>, String, String, i64)> = conn
        .query_row(
            "SELECT read_scopes, read_until, propose_scopes, write_scopes, blobs_read
             FROM agent_connections WHERE app_id = ?1 AND revoke_time IS NULL",
            params![app],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((read_raw, until, propose_raw, write_raw, blobs_read)) = row else {
        return Ok(vec![]);
    };
    if let Some(until) = until {
        if until.as_str() <= timefmt::now().as_str() {
            return Ok(vec![]);
        }
    }
    let mut out: Vec<String> = serde_json::from_str(&read_raw).unwrap_or_default();
    let proposes: Vec<String> = serde_json::from_str(&propose_raw).unwrap_or_default();
    let writes: Vec<String> = serde_json::from_str(&write_raw).unwrap_or_default();
    out.extend(proposes);
    out.extend(writes);
    if blobs_read != 0 && !out.iter().any(|s| s == "blobs:read") {
        out.push("blobs:read".into());
    }
    Ok(out)
}

/// The authorization server metadata (RFC 8414) for an issuer.
pub fn server_metadata(issuer: &str) -> Value {
    json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/oauth/authorize"),
        "device_authorization_endpoint": format!("{issuer}/oauth/device/authorize"),
        "token_endpoint": format!("{issuer}/oauth/token"),
        "registration_endpoint": format!("{issuer}/oauth/register"),
        "revocation_endpoint": format!("{issuer}/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": [
            "authorization_code",
            "refresh_token",
            crate::device_flow::DEVICE_GRANT_TYPE,
        ],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": [SCOPE],
        "authorization_response_iss_parameter_supported": true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirects() {
        assert!(redirect_ok("http://localhost:33418/callback"));
        assert!(redirect_ok("http://127.0.0.1/cb"));
        assert!(redirect_ok("https://app.example.com/cb"));
        assert!(!redirect_ok("http://evil.example.com/cb"));
        assert!(!redirect_ok("http://localhost.evil.com/cb"));
        assert!(!redirect_ok("https://app.example.com/cb#x"));
        assert!(!redirect_ok("javascript:alert(1)"));
        assert_eq!(
            redirect_with(
                "http://localhost:1/cb?a=1",
                &[("code", "x y"), ("state", "s&t")]
            ),
            "http://localhost:1/cb?a=1&code=x%20y&state=s%26t"
        );
    }

    #[test]
    fn the_whole_flow_with_rotation_and_reuse_detection() {
        let store = Store::open_in_memory().unwrap();
        crate::schema::test_schemas::register(&store, &["receipts"]);
        store
            .create_superuser_with_id(Some("alex"), "alex@example.com", Some("password123"), Some("Alex"), "test")
            .unwrap();
        let client = store
            .register_client("Claude Code", &["http://localhost:5555/callback".into()])
            .unwrap();
        let verifier = "a".repeat(50);
        let challenge = s256(&verifier);
        assert!(store
            .start_authorization(
                &client,
                "http://localhost:5555/callback",
                &challenge,
                "plain",
                None,
                None
            )
            .is_err());
        let req = store
            .start_authorization(
                &client,
                "http://localhost:5555/callback",
                &challenge,
                "S256",
                Some("st"),
                Some("build"),
            )
            .unwrap();
        let shown = store.authorization_request(&req).unwrap();
        assert_eq!(shown.client_name, "Claude Code");
        assert_eq!(shown.redirect_host, "this computer");

        let to = store
            .approve_authorization(
                &req,
                "superusers/alex",
                true,
                &["receipts".into()],
                3600,
                "http://localhost:8787",
            )
            .unwrap();
        assert!(
            to.starts_with("http://localhost:5555/callback?code=hsc_") && to.contains("&state=st"),
            "{to}"
        );
        let code = to
            .split("code=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap()
            .to_string();
        assert!(
            store.authorization_request(&req).is_err(),
            "used up once approved"
        );

        assert!(store
            .exchange_code(
                &code,
                &client.client_id,
                "http://localhost:5555/callback",
                "wrong-verifier-wrong-verifier-wrong-verifier"
            )
            .is_err());
        assert!(store
            .exchange_code(
                &code,
                &client.client_id,
                "http://localhost:5555/callback",
                &verifier
            )
            .is_err());
        assert!(store.agent_connections(None).unwrap().is_empty());

        // Again, properly.
        let req = store
            .start_authorization(
                &client,
                "http://localhost:5555/callback",
                &challenge,
                "S256",
                None,
                None,
            )
            .unwrap();
        let to = store
            .approve_authorization(&req, "superusers/alex", true, &[], 0, "x")
            .unwrap();
        let code = to
            .split("code=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap()
            .to_string();
        let t1 = store
            .exchange_code(
                &code,
                &client.client_id,
                "http://localhost:5555/callback",
                &verifier,
            )
            .unwrap();
        assert_eq!(t1.expires_in, 3600);
        let who = store.authenticate(&t1.access_token).unwrap();
        assert!(
            !who.can(crate::auth::Access::Read, "receipts"),
            "no real data without a read approval"
        );

        let t2 = store
            .refresh_agent(&t1.refresh_token, &client.client_id)
            .unwrap();
        assert_ne!(t2.refresh_token, t1.refresh_token);
        assert!(store.authenticate(&t2.access_token).is_ok());
        // The old refresh token coming back ends the connection.
        assert!(store
            .refresh_agent(&t1.refresh_token, &client.client_id)
            .is_err());
        assert!(store
            .refresh_agent(&t2.refresh_token, &client.client_id)
            .is_err());
        assert!(
            store.authenticate(&t2.access_token).is_err(),
            "its agent app is gone too"
        );
    }

    #[test]
    fn is_agent_connection_distinguishes_agents_from_regular_apps() {
        let store = Store::open_in_memory().unwrap();
        let verifier = "v".repeat(50);
        let challenge = s256(&verifier);

        let agent_client = store
            .register_client("Builder", &["http://127.0.0.1:8888/cb".into()])
            .unwrap();
        let agent_req = store
            .start_authorization(
                &agent_client,
                "http://127.0.0.1:8888/cb",
                &challenge,
                "S256",
                None,
                Some(SCOPE),
            )
            .unwrap();
        let agent_redirect = store
            .approve_authorization(&agent_req, "superusers/alex", true, &[], 0, "https://h")
            .unwrap();
        let agent_code = agent_redirect
            .split("code=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        store
            .exchange_code(
                agent_code,
                &agent_client.client_id,
                "http://127.0.0.1:8888/cb",
                &verifier,
            )
            .unwrap();
        let agent_app_id = store.agent_connections(None).unwrap()[0]
            .app
            .strip_prefix("apps/")
            .unwrap()
            .to_string();
        assert!(store.is_agent_connection(&agent_app_id).unwrap());

        store
            .create_app(Some("regular-app"), "Regular", vec!["tasks:read".into()])
            .unwrap();
        assert!(!store.is_agent_connection("regular-app").unwrap());
    }

    #[test]
    fn oauth_propose_scopes_grant_and_update() {
        let store = Store::open_in_memory().unwrap();
        let tasks = crate::Collection {
            name: "tasks".into(),
            parent: None,
            type_name: "task".into(),
            id_prefix: "tk".into(),
            description: String::new(),
            fields: vec![crate::Field::new("title", crate::Kind::string())],
            policy: None,
        };
        store.register_collection(&tasks, "superusers/alex").unwrap();

        let verifier = "v".repeat(50);
        let challenge = s256(&verifier);
        let client = store
            .register_client("Claude", &["http://127.0.0.1:9999/cb".into()])
            .unwrap();
        let req_id = store
            .start_authorization(
                &client,
                "http://127.0.0.1:9999/cb",
                &challenge,
                "S256",
                None,
                Some(SCOPE),
            )
            .unwrap();
        let grants = AgentGrantSpec {
            read: vec![],
            propose: vec!["tasks".into()],
            write: vec![],
            blobs_read: false,
            include_builder: false,
            read_seconds: None,
        };
        let redirect = store
            .approve_authorization_with_grants(&req_id, "superusers/alex", true, &grants, "https://h")
            .unwrap();
        let code = redirect
            .split("code=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        let tok = store
            .exchange_code(code, &client.client_id, "http://127.0.0.1:9999/cb", &verifier)
            .unwrap();

        let conns = store.agent_connections(None).unwrap();
        assert_eq!(conns.len(), 1);
        assert_eq!(conns[0].propose_scopes, vec!["tasks:propose"]);
        assert_eq!(conns[0].read_scopes, vec!["tasks:read"]);
        assert!(conns[0].write_scopes.is_empty());

        let who = store.authenticate(&tok.access_token).unwrap();
        assert_eq!(
            crate::access::effective_collection_access_level(&who, "tasks"),
            "propose"
        );

        // Downgrade to read-only via live update without reconnecting OAuth.
        let updated = store
            .update_agent_connection_grants(
                &conns[0].id,
                "superusers/alex",
                true,
                &AgentGrantSpec {
                    read: vec!["tasks".into()],
                    propose: vec![],
                    write: vec![],
                    blobs_read: false,
                    include_builder: false,
                    read_seconds: None,
                },
            )
            .unwrap();
        assert!(updated.propose_scopes.is_empty());
        assert_eq!(updated.read_scopes, vec!["tasks:read"]);
        let who2 = store.authenticate(&tok.access_token).unwrap();
        assert_eq!(
            crate::access::effective_collection_access_level(&who2, "tasks"),
            "read"
        );
    }
}

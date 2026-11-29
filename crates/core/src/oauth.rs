//! OAuth 2.1 for agents: how Claude Code and other MCP clients, and the
//! `homestead` CLI, connect to a Homestead without anyone copying tokens.
//!
//! The hub is both the authorization server and the resource server. A
//! client registers itself (RFC 7591), sends a person to the hub's approval
//! page with PKCE (S256 only), and trades the code for an access token that
//! lasts an hour and a refresh token that rotates on every use and lapses
//! after 30 days unused. Reusing an old refresh token ends the connection,
//! since it means a copy leaked.
//!
//! Each approval makes one **connection**. With the `build` scope it's an
//! agent's, backed by an app with the builder scopes (schema, sandboxes,
//! proposals): it works on sample data and can only suggest installs, and a
//! person may also let it read some real collections for a limited time.
//! With record permissions instead (`tasks:write …`) it's a connected app's,
//! such as one on a phone; see `connect`.

use std::collections::HashMap;

use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::access::AccessPolicy;
use crate::app::{AiManifestConfig, NativeLinksConfig};
use crate::auth::{hash_secret, Role};
use crate::bindings::{CollectionResolution, OverlapSuggestion};
use crate::schema::Collection;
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
    write_scopes    TEXT NOT NULL DEFAULT '[]',
    propose_scopes  TEXT NOT NULL DEFAULT '[]',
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
/// The longest a person can let an agent read real data in one approval.
pub const MAX_READ_SECONDS: i64 = 24 * 3600;

/// What an approved agent may do: build in sandboxes and propose.
pub const BUILD_SCOPES: &[&str] = &["schema:read", "sandboxes:write", "proposals:write"];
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
    /// Identified by a metadata document the hub fetched.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub verified: bool,
    /// From the document: the most it may ask for, and its `ext` names.
    #[serde(skip)]
    pub permissions: Vec<String>,
    #[serde(skip)]
    pub extensions: Vec<String>,
    /// Declared schema version (defaults to 1).
    pub schema_version: u32,
    /// Collections declared by this client during registration or metadata fetch.
    #[serde(default)]
    pub collections: Vec<Collection>,
    /// Optional Homestead AI metadata declared by this client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiManifestConfig>,
    /// Optional declarative access policy declared by this client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<AccessPolicy>,
    /// Optional native Universal Links / App Links / custom-scheme metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_links: Option<NativeLinksConfig>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Tokens {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: i64,
    pub refresh_token: String,
    pub scope: String,
}

/// Tokens returned when a native app claims an app-scoped invite via
/// `POST /v1/invites/{id}:claimForApp`.
#[derive(Debug, Clone, Serialize)]
pub struct ClaimedAppTokens {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: i64,
    pub refresh_token: String,
    pub scope: String,
    pub client_id: String,
    pub app: String,
    pub person: String,
    pub connection_id: String,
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
    /// `agent` (builds) or `app` (uses the family's records).
    pub kind: &'static str,
    /// The client proved who it is with a metadata document.
    pub verified: bool,
    /// For verified apps, where they're published, like `chorely.app`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    /// For apps: what they ask for, in plain words.
    pub permissions: Vec<String>,
    /// For apps: `ready` (already allowed for the household), `new` or
    /// `more` (an admin needs to allow it), `pending` (already asked), or
    /// `declined`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub household: Option<String>,
    /// For apps: the deterministic household app ID (`app_key`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_key: Option<String>,
    /// Declared app schema version (defaults to 1).
    pub schema_version: u32,
    /// Collections declared by this client.
    #[serde(default)]
    pub collections: Vec<Collection>,
    /// Detected overlaps against existing household collections.
    #[serde(default)]
    pub overlap_suggestions: Vec<OverlapSuggestion>,
    /// Optional Homestead AI metadata declared by this client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiManifestConfig>,
    /// Optional declarative access policy declared by this client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<AccessPolicy>,
    /// Optional native Universal Links / App Links / custom-scheme metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_links: Option<NativeLinksConfig>,
}

/// Per-collection permission grants for a connected AI assistant.
#[derive(Debug, Clone, Default, serde::Deserialize, Serialize)]
pub struct AgentGrantSpec {
    /// Collections granted read-only access (`<c>:read`).
    #[serde(default)]
    pub read: Vec<String>,
    /// Collections granted direct write access (`<c>:write`, implies read).
    #[serde(default)]
    pub write: Vec<String>,
    /// Collections granted read + proposal access (`<c>:read` + `proposals:write`).
    #[serde(default)]
    pub propose: Vec<String>,
    /// Whether `read_blob` (`blobs:read`) is enabled for this assistant.
    #[serde(default)]
    pub blobs_read: bool,
    /// Whether app-builder tools (`schema:read`, `sandboxes:write`, `proposals:write`) are enabled.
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
    write_scopes: Vec<String>,
    propose_scopes: Vec<String>,
    read_until: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Connection {
    pub path: String,
    pub id: String,
    /// `agent` or `app`.
    pub kind: String,
    /// For apps: `ready`, `waiting` (for an admin) or `declined`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access: Option<String>,
    pub client_name: String,
    pub app: String,
    pub person: String,
    pub read_scopes: Vec<String>,
    pub write_scopes: Vec<String>,
    pub propose_scopes: Vec<String>,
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

/// Loopback redirect URIs (RFC 8252), HTTPS ones (which phones can hand to
/// the app that claims them), or an app's own reverse-domain scheme
/// (`com.example.app:/oauth`), with no fragment.
pub(crate) fn redirect_ok(uri: &str) -> bool {
    if uri.contains('#') || uri.len() > 500 {
        return false;
    }
    if uri.starts_with("https://") {
        return uri.len() > "https://".len();
    }
    if let Some((scheme, rest)) = uri.split_once(':') {
        if is_app_scheme(scheme) {
            return rest.starts_with('/') && !rest.starts_with("//");
        }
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

fn is_loopback(uri: &str) -> bool {
    uri.starts_with("http://")
}

/// A private-use scheme (RFC 8252 §7.1): reverse-domain, with a dot.
fn is_app_scheme(scheme: &str) -> bool {
    scheme.contains('.')
        && scheme.starts_with(|c: char| c.is_ascii_lowercase())
        && scheme
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ".+-".contains(c))
}

/// True when all redirect URIs use reverse-domain private-use native app
/// schemes (e.g. `app.familyphotos:/oauth`), never loopback `http://`.
fn is_reusable_native_redirect_set(uris: &[String]) -> bool {
    !uris.is_empty()
        && uris.iter().all(|u| {
            !u.starts_with("http://")
                && !u.starts_with("https://")
                && u.split_once(':').is_some_and(|(scheme, rest)| {
                    is_app_scheme(scheme) && rest.starts_with('/') && !rest.starts_with("//")
                })
        })
}

fn canonical_redirect_set(uris: &[String]) -> Vec<String> {
    let mut out = uris.to_vec();
    out.sort();
    out.dedup();
    out
}

/// The scopes of a request: `build` for agents, or app permissions validated
/// against declared and registered collections.
fn parse_scope_with_context(
    scope: &str,
    declared: &[Collection],
    registered: &[String],
) -> std::result::Result<Vec<String>, OAuthError> {
    let parts: Vec<String> = scope.split_whitespace().map(str::to_string).collect();
    if parts.is_empty() || parts.iter().all(|s| s == SCOPE) {
        return Ok(vec![SCOPE.to_string()]);
    }
    if parts.iter().any(|s| s == SCOPE) {
        return Err(oauth(
            "invalid_scope",
            "ask for \"build\" or for record permissions, not both",
        ));
    }
    crate::connect::check_app_scopes_for(&parts, declared, registered)
        .map_err(|e| oauth("invalid_scope", e.to_string()))?;
    Ok(parts)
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
        self.register_client_with_schema(name, redirect_uris, 1, &[], &[])
    }

    /// Dynamic client registration (RFC 7591) with optional declared
    /// `schema_version`, `collections`, and `scopes` so native apps can declare
    /// their data schemas directly during sign-in without hosting a website.
    pub fn register_client_with_schema(
        &self,
        name: &str,
        redirect_uris: &[String],
        schema_version: u32,
        collections: &[Collection],
        scopes: &[String],
    ) -> std::result::Result<Client, OAuthError> {
        self.register_client_with_metadata(name, redirect_uris, schema_version, collections, scopes, None)
    }

    /// Dynamic client registration (RFC 7591) with optional declared schema,
    /// scopes, and `ai` capability metadata.
    pub fn register_client_with_metadata(
        &self,
        name: &str,
        redirect_uris: &[String],
        schema_version: u32,
        collections: &[Collection],
        scopes: &[String],
        ai: Option<&AiManifestConfig>,
    ) -> std::result::Result<Client, OAuthError> {
        self.register_client_with_access(name, redirect_uris, schema_version, collections, scopes, ai, None)
    }

    /// Dynamic client registration (RFC 7591) with optional declared schema,
    /// scopes, `ai` metadata, and declarative `access` policy.
    #[allow(clippy::too_many_arguments)]
    pub fn register_client_with_access(
        &self,
        name: &str,
        redirect_uris: &[String],
        schema_version: u32,
        collections: &[Collection],
        scopes: &[String],
        ai: Option<&AiManifestConfig>,
        access: Option<&AccessPolicy>,
    ) -> std::result::Result<Client, OAuthError> {
        self.register_client_with_options(
            name,
            redirect_uris,
            schema_version,
            collections,
            scopes,
            ai,
            access,
            None,
        )
    }

    /// Dynamic client registration (RFC 7591) with optional declared schema,
    /// scopes, `ai` metadata, declarative `access` policy, and `native_links`.
    ///
    /// For zero-website native apps using reverse-domain custom URL schemes
    /// (e.g. `app.familyphotos:/oauth`), subsequent devices registering the
    /// same `client_name` and exact redirect URI set automatically reuse the
    /// household's already-approved `client_id` (without mutating stored
    /// metadata) so every family member's phone shares one household app.
    #[allow(clippy::too_many_arguments)]
    pub fn register_client_with_options(
        &self,
        name: &str,
        redirect_uris: &[String],
        schema_version: u32,
        collections: &[Collection],
        scopes: &[String],
        ai: Option<&AiManifestConfig>,
        access: Option<&AccessPolicy>,
        native_links: Option<&NativeLinksConfig>,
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
        if let Some(ai_cfg) = ai {
            ai_cfg
                .validate()
                .map_err(|e| oauth("invalid_client_metadata", e.to_string()))?;
        }
        let normalized = self
            .validate_declared_collections(schema_version, collections)
            .map_err(|e| oauth("invalid_client_metadata", e.to_string()))?;
        if let Some(acc) = access {
            acc.validate(&normalized)
                .map_err(|e| oauth("invalid_client_metadata", e.to_string()))?;
        }
        let norm_links = match native_links {
            Some(nl) => {
                let n = nl
                    .normalized()
                    .map_err(|e| oauth("invalid_client_metadata", e.to_string()))?;
                if n.is_empty() {
                    None
                } else {
                    Some(n)
                }
            }
            None => None,
        };

        if !scopes.is_empty() && !scopes.iter().all(|s| s == SCOPE) {
            if scopes.iter().any(|s| s == SCOPE) {
                return Err(oauth(
                    "invalid_scope",
                    "ask for \"build\" or for record permissions, not both",
                ));
            }
            let registered: Vec<String> = self
                .collections()
                .map_err(OAuthError::from)?
                .into_iter()
                .map(|c| c.name)
                .collect();
            crate::connect::check_app_scopes_for(scopes, &normalized, &registered)
                .map_err(|e| oauth("invalid_scope", e.to_string()))?;
        }

        let colls_json = serde_json::to_string(&normalized)
            .map_err(|e| oauth("server_error", format!("can't serialize collections: {e}")))?;
        let perms_json = if scopes.is_empty() {
            None
        } else {
            Some(serde_json::to_string(scopes).expect("json"))
        };
        let ai_json = ai
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| oauth("server_error", format!("can't serialize ai config: {e}")))?;
        let access_json = access
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| oauth("server_error", format!("can't serialize access policy: {e}")))?;
        let links_json = norm_links
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| oauth("server_error", format!("can't serialize native_links: {e}")))?;

        // Multi-device native app identity without a hosted website: reuse the
        // existing dynamic client for the exact same (client_name, native redirect_uris).
        if is_reusable_native_redirect_set(redirect_uris) {
            let wanted_uris = canonical_redirect_set(redirect_uris);
            let candidate_ids: Vec<(String, Option<String>, bool)> = {
                let conn = self.conn();
                let mut stmt = conn.prepare(
                    "SELECT c.id, c.redirect_uris, a.state,
                            CASE WHEN apps.id IS NOT NULL AND apps.delete_time IS NULL THEN 1 ELSE 0 END
                     FROM oauth_clients c
                     LEFT JOIN app_approvals a ON a.client_id = c.id
                     LEFT JOIN apps ON apps.id = a.app_key
                     WHERE c.verified = 0 AND c.id LIKE 'hoc_%' AND c.name = ?1
                     ORDER BY c.create_time ASC",
                )?;
                let rows = stmt.query_map(params![name], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, i64>(3)? != 0,
                    ))
                })?;
                let mut out = Vec::new();
                for row in rows {
                    let (cid, uris_raw, approval_state, active_app) = row?;
                    let existing_uris: Vec<String> =
                        serde_json::from_str(&uris_raw).unwrap_or_default();
                    if canonical_redirect_set(&existing_uris) == wanted_uris {
                        out.push((cid, approval_state, active_app));
                    }
                }
                out
            };

            // 1. Prefer an already-approved active household app (never mutating its stored metadata).
            for (cid, state, active_app) in &candidate_ids {
                if state.as_deref() == Some("approved") && *active_app {
                    if let Some(existing) = self.oauth_client(cid).map_err(OAuthError::from)? {
                        return Ok(existing);
                    }
                }
            }
            // 2. Otherwise reuse a matching non-declined pending registration with identical metadata.
            for (cid, state, _) in &candidate_ids {
                if state.as_deref() == Some("declined") {
                    continue;
                }
                if let Some(existing) = self.oauth_client(cid).map_err(OAuthError::from)? {
                    if existing.schema_version == schema_version.max(1)
                        && existing.collections == normalized
                        && existing.permissions == scopes
                        && existing.ai == ai.cloned()
                        && existing.access == access.cloned()
                        && existing.native_links == norm_links
                    {
                        return Ok(existing);
                    }
                }
            }
        }

        let id = format!("hoc_{}", ids::random(24));
        self.conn().execute(
            "INSERT INTO oauth_clients (id, name, redirect_uris, create_time, permissions, schema_version, collections, ai, access_policy, native_links)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                id,
                name,
                serde_json::to_string(redirect_uris).expect("json"),
                timefmt::now(),
                perms_json,
                schema_version,
                colls_json,
                ai_json,
                access_json,
                links_json,
            ],
        )?;
        Ok(Client {
            client_id: id,
            client_name: name.to_string(),
            redirect_uris: redirect_uris.to_vec(),
            verified: false,
            permissions: scopes.to_vec(),
            extensions: vec![],
            schema_version,
            collections: normalized,
            ai: ai.cloned(),
            access: access.cloned(),
            native_links: norm_links,
        })
    }

    pub fn oauth_client(&self, id: &str) -> Result<Option<Client>> {
        type ClientRow = (
            String,
            String,
            i64,
            Option<String>,
            Option<String>,
            u32,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let row: Option<ClientRow> = self
            .conn()
            .query_row(
                "SELECT name, redirect_uris, verified, permissions, extensions, schema_version, collections, ai, access_policy, native_links
                 FROM oauth_clients WHERE id = ?1",
                params![id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                        r.get(9)?,
                    ))
                },
            )
            .optional()?;
        let list = |s: Option<String>| -> Vec<String> {
            s.and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        };
        Ok(row.map(
            |(
                name,
                uris,
                verified,
                perms,
                ext,
                schema_version,
                colls,
                ai_raw,
                access_raw,
                links_raw,
            )| Client {
                client_id: id.to_string(),
                client_name: name,
                redirect_uris: serde_json::from_str(&uris).unwrap_or_default(),
                verified: verified != 0,
                permissions: list(perms),
                extensions: list(ext),
                schema_version: schema_version.max(1),
                collections: serde_json::from_str(&colls).unwrap_or_default(),
                ai: ai_raw.and_then(|s| serde_json::from_str(&s).ok()),
                access: access_raw.and_then(|s| serde_json::from_str(&s).ok()),
                native_links: links_raw.and_then(|s| serde_json::from_str(&s).ok()),
            },
        ))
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
        let registered: Vec<String> = self
            .collections()
            .map_err(OAuthError::from)?
            .into_iter()
            .map(|c| c.name)
            .collect();
        let scopes =
            parse_scope_with_context(scope.unwrap_or(SCOPE), &client.collections, &registered)?;
        if scopes != [SCOPE] && client.verified && !client.permissions.is_empty() {
            if let Some(s) = scopes.iter().find(|s| !client.permissions.contains(s)) {
                return Err(oauth(
                    "invalid_scope",
                    format!("{s} isn't among the permissions the app publishes"),
                ));
            }
        }
        let scope = scopes.join(" ");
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
        let scopes: Vec<String> = scope.split_whitespace().map(str::to_string).collect();
        let is_app = scopes != [SCOPE];
        let key = is_app.then(|| crate::connect::app_key(&client_id, &client.client_name));
        let household = if let Some(ref key) = key {
            Some(match self.app_approval(key)? {
                None => "new".to_string(),
                Some(a) if a.client_id != client_id => "new".to_string(),
                Some(a)
                    if crate::connect::covers(&a.approved_scopes, &scopes)
                        && self.app(key).is_ok() =>
                {
                    "ready".into()
                }
                Some(a) if a.state == "pending" && crate::connect::covers(&a.scopes, &scopes) => {
                    "pending".into()
                }
                Some(a) if a.state == "declined" => "declined".into(),
                Some(a) if a.approved_scopes.is_empty() => "new".into(),
                Some(_) => "more".into(),
            })
        } else {
            None
        };
        let overlap_suggestions = if let Some(ref key) = key {
            if !client.collections.is_empty() {
                crate::bindings::suggest_overlaps(self, key, &client.collections)?
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        Ok(Request {
            kind: if is_app { "app" } else { "agent" },
            verified: client.verified,
            publisher: client.verified.then(|| host_of(&client_id)),
            permissions: if is_app {
                crate::connect::describe_scopes(&scopes, &client.extensions)
            } else {
                vec![]
            },
            household,
            app_key: key,
            schema_version: client.schema_version,
            collections: client.collections,
            overlap_suggestions,
            ai: client.ai,
            access: client.access,
            native_links: client.native_links,
            id: id.to_string(),
            client_id,
            client_name: client.client_name.clone(),
            redirect_host: if is_loopback(&redirect_uri) {
                "this computer".into()
            } else if !redirect_uri.starts_with("https://") {
                format!("the {} app", client.client_name)
            } else {
                host_of(&redirect_uri)
            },
            loopback: is_loopback(&redirect_uri),
            redirect_uri,
            scope,
            expire_time,
        })
    }

    /// A person approves: makes the agent or app connection and returns where
    /// to send the browser, with the code.
    pub fn approve_authorization(
        &self,
        id: &str,
        person: &str,
        role: Role,
        read: &[String],
        read_seconds: i64,
        issuer: &str,
    ) -> Result<String> {
        self.approve_authorization_with_resolutions(
            id,
            person,
            role,
            read,
            read_seconds,
            issuer,
            &HashMap::new(),
        )
    }

    /// Like `approve_authorization`, also accepting optional admin
    /// `collection_resolutions` when an admin approves a connected app inline.
    /// Non-admin callers' `collection_resolutions` are ignored and the app is
    /// queued in `app_approvals` waiting for an admin.
    #[allow(clippy::too_many_arguments)]
    pub fn approve_authorization_with_resolutions(
        &self,
        id: &str,
        person: &str,
        role: Role,
        read: &[String],
        read_seconds: i64,
        issuer: &str,
        collection_resolutions: &HashMap<String, CollectionResolution>,
    ) -> Result<String> {
        let grants = AgentGrantSpec {
            read: read.to_vec(),
            write: Vec::new(),
            propose: Vec::new(),
            blobs_read: false,
            include_builder: true,
            read_seconds: if read.is_empty() {
                None
            } else {
                Some(read_seconds)
            },
        };
        self.approve_authorization_with_grants(
            id,
            person,
            role,
            &grants,
            issuer,
            collection_resolutions,
        )
    }

    /// Approves an OAuth request with tiered per-collection assistant grants
    /// (persistent by default when `grants.read_seconds` is `None`).
    pub fn approve_authorization_with_grants(
        &self,
        id: &str,
        person: &str,
        role: Role,
        grants: &AgentGrantSpec,
        issuer: &str,
        collection_resolutions: &HashMap<String, CollectionResolution>,
    ) -> Result<String> {
        if role == Role::Guest {
            return Err(Error::PermissionDenied(
                "guests can't connect agents".into(),
            ));
        }
        let req = self.authorization_request(id)?;
        if req.kind == "app" {
            return self.approve_app(&req, person, role, issuer, collection_resolutions);
        }
        let validated = self.validate_agent_grants(role, grants)?;
        let mut base_scopes: Vec<String> = if grants.include_builder {
            BUILD_SCOPES.iter().map(|s| s.to_string()).collect()
        } else {
            Vec::new()
        };
        if !validated.propose_scopes.is_empty() && !base_scopes.iter().any(|s| s == "proposals:write") {
            base_scopes.push("proposals:write".into());
        }
        let app = self.create_app(Some(&ids::generate("ag")), &req.client_name, base_scopes)?;
        let conn_id = ids::generate("ac");
        let code = secret('c');
        {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO agent_connections
                    (id, client_id, app_id, person, scope, read_scopes, read_until, write_scopes, propose_scopes, blobs_read, include_builder, create_time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    conn_id,
                    req.client_id,
                    app.id,
                    person,
                    req.scope,
                    serde_json::to_string(&validated.read_scopes).expect("json"),
                    validated.read_until,
                    serde_json::to_string(&validated.write_scopes).expect("json"),
                    serde_json::to_string(&validated.propose_scopes).expect("json"),
                    i64::from(grants.blobs_read),
                    i64::from(grants.include_builder),
                    timefmt::now()
                ],
            )?;
            conn.execute(
                "UPDATE oauth_requests SET code_hash = ?2, code_expire = ?3, connection_id = ?4 WHERE id = ?1",
                params![id, hash_secret(&code), timefmt::after(CODE_SECONDS), conn_id],
            )?;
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
        role: Role,
        grants: &AgentGrantSpec,
    ) -> Result<ValidatedAgentGrants> {
        let mut seen = std::collections::BTreeSet::new();
        let mut read_scopes = Vec::new();
        let mut write_scopes = Vec::new();
        let mut propose_scopes = Vec::new();

        for c in &grants.write {
            let coll = self.collection(c)?;
            if coll.name == "people" && role != Role::Admin {
                return Err(Error::PermissionDenied(
                    "only admins can let an agent write people".into(),
                ));
            }
            if seen.insert(coll.name.clone()) {
                write_scopes.push(format!("{}:write", coll.name));
                read_scopes.push(format!("{}:read", coll.name));
            }
        }
        for c in &grants.propose {
            let coll = self.collection(c)?;
            if coll.name == "people" && role != Role::Admin {
                return Err(Error::PermissionDenied(
                    "only admins can let an agent read people".into(),
                ));
            }
            if seen.insert(coll.name.clone()) {
                propose_scopes.push(coll.name.clone());
                read_scopes.push(format!("{}:read", coll.name));
            }
        }
        for c in &grants.read {
            let coll = self.collection(c)?;
            if coll.name == "people" && role != Role::Admin {
                return Err(Error::PermissionDenied(
                    "only admins can let an agent read people".into(),
                ));
            }
            if seen.insert(coll.name.clone()) {
                read_scopes.push(format!("{}:read", coll.name));
            }
        }
        let read_until = match grants.read_seconds {
            Some(secs) if !read_scopes.is_empty() || !write_scopes.is_empty() || grants.blobs_read => {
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
            write_scopes,
            propose_scopes,
            read_until,
        })
    }

    /// Updates an active agent connection's persistent per-collection permissions
    /// without forcing the user to reconnect OAuth.
    pub fn update_agent_connection_grants(
        &self,
        id: &str,
        actor: &str,
        role: Role,
        grants: &AgentGrantSpec,
    ) -> Result<Connection> {
        let (app_id, kind): (String, String) = self
            .conn()
            .query_row(
                "SELECT app_id, kind FROM agent_connections WHERE id = ?1 AND revoke_time IS NULL",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("agent-connections/{id} not found")))?;
        if kind != "agent" {
            return Err(Error::FailedPrecondition(
                "only AI assistant connections can be updated this way".into(),
            ));
        }
        let validated = self.validate_agent_grants(role, grants)?;
        let mut base_scopes: Vec<String> = if grants.include_builder {
            BUILD_SCOPES.iter().map(|s| s.to_string()).collect()
        } else {
            Vec::new()
        };
        if !validated.propose_scopes.is_empty() && !base_scopes.iter().any(|s| s == "proposals:write") {
            base_scopes.push("proposals:write".into());
        }
        {
            let conn = self.conn();
            conn.execute(
                "UPDATE agent_connections
                 SET read_scopes = ?2, read_until = ?3, write_scopes = ?4, propose_scopes = ?5,
                     blobs_read = ?6, include_builder = ?7
                 WHERE id = ?1",
                params![
                    id,
                    serde_json::to_string(&validated.read_scopes).expect("json"),
                    validated.read_until,
                    serde_json::to_string(&validated.write_scopes).expect("json"),
                    serde_json::to_string(&validated.propose_scopes).expect("json"),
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

    /// Connecting an app: the household's app is made or asked for, and
    /// the connection acts through it for this person. When an admin approves
    /// inline, approval + collection/binding provisioning + connection creation
    /// happen atomically in one transaction.
    fn approve_app(
        &self,
        req: &Request,
        person: &str,
        role: Role,
        issuer: &str,
        collection_resolutions: &HashMap<String, CollectionResolution>,
    ) -> Result<String> {
        let client = self
            .oauth_client(&req.client_id)?
            .ok_or_else(|| Error::NotFound("that app is gone".into()))?;
        let scopes: Vec<String> = req.scope.split_whitespace().map(str::to_string).collect();
        let key = crate::connect::app_key(&req.client_id, &client.client_name);
        let is_admin = role == Role::Admin;
        let empty = HashMap::new();
        let effective_resolutions = if is_admin {
            collection_resolutions
        } else {
            &empty
        };

        let conn_id = ids::generate("ac");
        let code = secret('c');
        let state: Option<String> = {
            let mut conn = self.conn();
            let tx = conn.transaction()?;

            crate::connect::request_app_conn(
                &tx,
                &key,
                &req.client_id,
                &client.client_name,
                &scopes,
                &client.extensions,
                client.schema_version,
                &client.collections,
                client.ai.as_ref(),
                client.access.as_ref(),
                client.native_links.as_ref(),
                &client.redirect_uris,
                person,
                is_admin,
                effective_resolutions,
            )?;

            let now = timefmt::now();
            tx.execute(
                "INSERT INTO agent_connections (id, client_id, app_id, person, scope, create_time, kind, app_key)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'app', ?3)",
                params![conn_id, req.client_id, key, person, req.scope, now],
            )?;
            tx.execute(
                "UPDATE oauth_requests SET code_hash = ?2, code_expire = ?3, connection_id = ?4 WHERE id = ?1",
                params![req.id, hash_secret(&code), timefmt::after(CODE_SECONDS), conn_id],
            )?;
            tx.execute(
                "INSERT INTO auth_events (time, actor, action, target) VALUES (?1, ?2, ?3, ?4)",
                params![now, person, "app.connect", format!("agent-connections/{conn_id}")],
            )?;
            let state: Option<String> = tx.query_row(
                "SELECT state FROM oauth_requests WHERE id = ?1",
                params![req.id],
                |r| r.get(0),
            )?;
            tx.commit()?;
            state
        };

        let mut params = vec![("code", code.as_str()), ("iss", issuer)];
        if let Some(s) = state.as_deref() {
            params.push(("state", s));
        }
        Ok(redirect_with(&req.redirect_uri, &params))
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
        let row: Option<CodeRow> = self
            .conn()
            .query_row(
                "SELECT id, client_id, redirect_uri, code_challenge, code_expire, connection_id, used
                 FROM oauth_requests WHERE code_hash = ?1",
                params![hash_secret(code)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
            )
            .optional()?;
        let bad = || oauth("invalid_grant", "the code is wrong, used or too old");
        let (id, cid, ruri, challenge, expire, connection, used) = row.ok_or_else(bad)?;
        let connection = connection.ok_or_else(bad)?;
        if used != 0 {
            // A code used twice may have been stolen: end what it made.
            self.revoke_connection(&connection)?;
            return Err(bad());
        }
        self.conn().execute(
            "UPDATE oauth_requests SET used = 1 WHERE id = ?1",
            params![id],
        )?;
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
        self.issue_agent_tokens(&connection)
    }

    /// `grant_type=refresh_token`, rotating the refresh token.
    pub fn refresh_agent(
        &self,
        refresh: &str,
        client_id: &str,
    ) -> std::result::Result<Tokens, OAuthError> {
        let hash = hash_secret(refresh);
        let row: Option<RefreshRow> = self
            .conn()
            .query_row(
                "SELECT id, client_id, refresh_hash, previous_hash, refresh_expire, revoke_time FROM agent_connections
                 WHERE refresh_hash = ?1 OR previous_hash = ?1",
                params![hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()?;
        let bad = || {
            oauth(
                "invalid_grant",
                "this connection has ended; connect the agent again",
            )
        };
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
            // An old refresh token came back: a copy leaked. End it.
            self.revoke_connection(&id)?;
            return Err(bad());
        }
        self.issue_agent_tokens(&id)
    }

    /// Claims an app-scoped invite directly for a native app without a browser
    /// passkey sign-in or second OAuth approval. Binds directly to the household's
    /// approved `apps/{app_id}` and issues rotating OAuth tokens.
    pub fn claim_invite_for_app(
        &self,
        invite_id: &str,
        secret: &str,
        device_name: Option<&str>,
        client_id: Option<&str>,
    ) -> Result<ClaimedAppTokens> {
        let ask = || {
            Error::FailedPrecondition(
                "this link no longer works; ask your family for a new one".into(),
            )
        };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        #[allow(clippy::type_complexity)]
        let row: Option<(
            String,
            String,
            i64,
            i64,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        )> = tx
            .query_row(
                "SELECT person, secret_hash, max_devices, claimed, claim_end_time, revoke_time,
                        app_id, initial_grants, initial_groups
                 FROM invites WHERE id = ?1",
                params![invite_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                },
            )
            .optional()?;
        let (
            person,
            secret_hash,
            max_devices,
            claimed,
            claim_end,
            revoked,
            app_id_opt,
            initial_grants_raw,
            initial_groups_raw,
        ) = row.ok_or_else(ask)?;

        if !crate::auth::constant_time_eq(&secret_hash, &hash_secret(secret)) {
            return Err(ask());
        }
        let now = timefmt::now();
        if revoked.is_some() || claim_end <= now || claimed >= max_devices {
            return Err(ask());
        }
        let Some(app_id) = app_id_opt.filter(|s| !s.is_empty()) else {
            return Err(Error::FailedPrecondition(
                "this invite is not linked to an app; open it in your browser instead".into(),
            ));
        };
        let pid = person
            .strip_prefix("people/")
            .ok_or_else(ask)?;
        crate::auth::person_role(&tx, pid)?.ok_or_else(ask)?;

        let app_scopes_raw: Option<String> = tx
            .query_row(
                "SELECT scopes FROM apps WHERE id = ?1 AND delete_time IS NULL",
                params![app_id],
                |r| r.get(0),
            )
            .optional()?;
        let app_scopes_raw = app_scopes_raw.ok_or_else(ask)?;
        let app_scopes: Vec<String> =
            serde_json::from_str(&app_scopes_raw).unwrap_or_default();

        // If the app has a household approval record, require it to be approved.
        let approval_row: Option<(String, String)> = tx
            .query_row(
                "SELECT app_key, state FROM app_approvals WHERE app_key = ?1 LIMIT 1",
                params![app_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((_, ref state)) = approval_row {
            if state != "approved" {
                return Err(Error::FailedPrecondition(
                    "this app is no longer approved for this Homestead".into(),
                ));
            }
        }
        let app_key = approval_row.map(|(k, _)| k);

        tx.execute(
            "UPDATE invites SET claimed = claimed + 1 WHERE id = ?1",
            params![invite_id],
        )?;

        let invite_actor = format!("invites/{invite_id}");
        if let Some(groups_raw) = initial_groups_raw {
            if let Ok(groups) = serde_json::from_str::<Vec<String>>(&groups_raw) {
                for g in groups {
                    if let Some(gid) = g.strip_prefix("groups/") {
                        let exists: Option<i64> = tx
                            .query_row(
                                "SELECT 1 FROM groups WHERE id = ?1 AND delete_time IS NULL",
                                params![gid],
                                |r| r.get(0),
                            )
                            .optional()?;
                        if exists.is_some() {
                            let n = tx.execute(
                                "INSERT OR IGNORE INTO group_members (group_id, person, create_time)
                                 VALUES (?1, ?2, ?3)",
                                params![gid, person, now],
                            )?;
                            if n > 0 {
                                crate::access::log_acl_change_conn(
                                    &tx,
                                    gid,
                                    std::slice::from_ref(&person),
                                    &["*".into()],
                                    &invite_actor,
                                    None,
                                )?;
                            }
                        }
                    }
                }
            }
        }
        if let Some(grants_raw) = initial_grants_raw {
            if let Ok(grants) = serde_json::from_str::<Vec<crate::access::NewGrant>>(&grants_raw) {
                for mut g in grants {
                    if g.grantee.is_empty() {
                        g.grantee = person.clone();
                    }
                    if g.app.is_none() {
                        g.app = Some(format!("apps/{app_id}"));
                    }
                    let _ = crate::access::create_or_upsert_grant_conn(
                        &tx,
                        g,
                        &invite_actor,
                        &invite_actor,
                        true,
                    );
                }
            }
        }

        let resolved_client_id = client_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("invite-app:{app_id}"));
        let conn_id = ids::generate("cn");
        let scope_str = app_scopes.join(" ");
        let _ = device_name;
        tx.execute(
            "INSERT INTO agent_connections (id, client_id, app_id, person, scope, create_time, kind, app_key)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'app', ?7)",
            params![
                conn_id,
                resolved_client_id,
                app_id,
                person,
                scope_str,
                now,
                app_key
            ],
        )?;
        tx.commit()?;
        drop(conn);

        let tokens = self
            .issue_agent_tokens(&conn_id)
            .map_err(|e| Error::Internal(e.description))?;
        Ok(ClaimedAppTokens {
            access_token: tokens.access_token,
            token_type: tokens.token_type,
            expires_in: tokens.expires_in,
            refresh_token: tokens.refresh_token,
            scope: tokens.scope,
            client_id: resolved_client_id,
            app: format!("apps/{app_id}"),
            person,
            connection_id: conn_id,
        })
    }

    fn issue_agent_tokens(&self, connection: &str) -> std::result::Result<Tokens, OAuthError> {
        let (app_id, scope, kind, person): (String, String, String, String) = self
            .conn()
            .query_row(
                "SELECT app_id, scope, kind, person FROM agent_connections WHERE id = ?1 AND revoke_time IS NULL",
                params![connection],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or_else(|| oauth("invalid_grant", "this connection has ended"))?;
        // Agents act as their own app; connected apps act for their person.
        let (principal, refresh_ttl) = if kind == "app" {
            if self.app(&app_id).is_err() {
                return Err(oauth(
                    "invalid_grant",
                    "an admin removed this app from the Homestead",
                ));
            }
            let pid = person.trim_start_matches("people/");
            let is_guest = crate::auth::person_role(&self.conn(), pid)
                .ok()
                .flatten()
                == Some(Role::Guest);
            let ttl = if is_guest {
                crate::auth::DEVICE_SECONDS
            } else {
                REFRESH_SECONDS
            };
            (format!("apps/{app_id}@{pid}"), ttl)
        } else {
            (format!("apps/{app_id}"), REFRESH_SECONDS)
        };
        let access =
            crate::auth::issue_kind(&self.conn(), "agent", &principal, Some(ACCESS_SECONDS))?;
        self.conn().execute(
            "UPDATE tokens SET connection = ?2 WHERE hash = ?1",
            params![hash_secret(&access.token), connection],
        )?;
        let refresh = secret('r');
        self.conn().execute(
            "UPDATE agent_connections SET previous_hash = refresh_hash, refresh_hash = ?2, refresh_expire = ?3, last_used_time = ?4
             WHERE id = ?1",
            params![connection, hash_secret(&refresh), timefmt::after(refresh_ttl), timefmt::now()],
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
        let row: Option<(String, String)> = self
            .conn()
            .query_row(
                "SELECT app_id, kind FROM agent_connections WHERE id = ?1 AND revoke_time IS NULL",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((app, kind)) = row else {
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
        // An agent's app is its own; a connected app's is the household's.
        if kind == "agent" {
            let _ = self.delete_app(&app);
        }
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
                    c.kind, c.scope, a.scopes, p.state,
                    c.write_scopes, c.propose_scopes, c.blobs_read, c.include_builder
             FROM agent_connections c JOIN apps a ON a.id = c.app_id AND a.delete_time IS NULL
             LEFT JOIN app_approvals p ON p.app_key = c.app_key
             WHERE c.revoke_time IS NULL AND (?1 IS NULL OR c.person = ?1)
               AND c.refresh_expire > ?2
             ORDER BY c.create_time DESC",
        )?;
        let rows = stmt.query_map(params![person, timefmt::now()], |r| {
            let id: String = r.get(0)?;
            let scopes: String = r.get(3)?;
            let kind: String = r.get(8)?;
            let access = (kind == "app").then(|| {
                let wanted: Vec<String> = r
                    .get::<_, String>(9)
                    .unwrap_or_default()
                    .split_whitespace()
                    .map(str::to_string)
                    .collect();
                let has: Vec<String> =
                    serde_json::from_str(&r.get::<_, String>(10).unwrap_or_default())
                        .unwrap_or_default();
                let state: Option<String> = r.get(11).unwrap_or(None);
                if crate::connect::covers(&has, &wanted) {
                    "ready"
                } else if state.as_deref() == Some("declined") {
                    "declined"
                } else {
                    "waiting"
                }
                .to_string()
            });
            let write_raw: String = r.get(12)?;
            let propose_raw: String = r.get(13)?;
            let blobs_read: i64 = r.get(14)?;
            let include_builder: i64 = r.get(15)?;
            Ok(Connection {
                path: format!("agent-connections/{id}"),
                id,
                kind,
                access,
                app: format!("apps/{}", r.get::<_, String>(1)?),
                person: r.get(2)?,
                read_scopes: serde_json::from_str(&scopes).unwrap_or_default(),
                write_scopes: serde_json::from_str(&write_raw).unwrap_or_default(),
                propose_scopes: serde_json::from_str(&propose_raw).unwrap_or_default(),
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

    /// True if `app_id` belongs to an OAuth builder agent connection (`kind = 'agent'`).
    pub fn is_agent_connection(&self, app_id: &str) -> Result<bool> {
        let found: i64 = self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_connections WHERE app_id = ?1 AND kind = 'agent')",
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
            "SELECT read_scopes, read_until, write_scopes, propose_scopes, blobs_read
             FROM agent_connections WHERE app_id = ?1 AND revoke_time IS NULL",
            params![app],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((read_raw, until, write_raw, propose_raw, blobs_read)) = row else {
        return Ok(vec![]);
    };
    if let Some(until) = until {
        if until.as_str() <= timefmt::now().as_str() {
            return Ok(vec![]);
        }
    }
    let mut out: Vec<String> = serde_json::from_str(&read_raw).unwrap_or_default();
    let writes: Vec<String> = serde_json::from_str(&write_raw).unwrap_or_default();
    out.extend(writes);
    let proposes: Vec<String> = serde_json::from_str(&propose_raw).unwrap_or_default();
    for coll in proposes {
        let r = format!("{coll}:read");
        if !out.contains(&r) {
            out.push(r);
        }
    }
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
        "token_endpoint": format!("{issuer}/oauth/token"),
        "registration_endpoint": format!("{issuer}/oauth/register"),
        "revocation_endpoint": format!("{issuer}/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": [
            SCOPE,
            "people:read",
            "people:write",
            "blobs:read",
            "blobs:write"
        ],
        "authorization_response_iss_parameter_supported": true,
        "client_id_metadata_document_supported": true,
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
        store.complete_setup("Ellis", "alex", "Alex").unwrap();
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
                "people/alex",
                Role::Admin,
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
        // The code was spent by that try, so even the right verifier fails now,
        // and the connection it made is ended.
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
            .approve_authorization(&req, "people/alex", Role::Admin, &[], 0, "x")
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
    fn register_client_with_schema_validates_scopes_and_survives_backup_restore() {
        use crate::schema::{Field, Kind};

        let store = Store::open_in_memory().unwrap();
        store.complete_setup("Ellis", "alex", "Alex").unwrap();

        let recipes = Collection {
            name: "recipes".into(),
            type_name: "recipe".into(),
            id_prefix: String::new(),
            description: "Family recipes".into(),
            fields: vec![
                Field {
                    name: "title".into(),
                    kind: Kind::String,
                    required: true,
                    description: String::new(),
                },
                Field {
                    name: "photo".into(),
                    kind: Kind::Reference {
                        collection: "blobs".into(),
                    },
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "author".into(),
                    kind: Kind::Reference {
                        collection: "people".into(),
                    },
                    required: false,
                    description: String::new(),
                },
            ],
        };
        let meal_plans = Collection {
            name: "meal_plans".into(),
            type_name: "meal_plan".into(),
            id_prefix: "mp".into(),
            description: "Weekly plan".into(),
            fields: vec![Field {
                name: "recipe".into(),
                kind: Kind::Reference {
                    collection: "recipes".into(),
                },
                required: true,
                description: String::new(),
            }],
        };

        // Cross-collection reference within declared batch succeeds.
        let client = store
            .register_client_with_schema(
                "Meal Buddy",
                &["app.mealbuddy:/oauth".into()],
                2,
                &[meal_plans.clone(), recipes.clone()],
                &["recipes:write".into(), "meal_plans:write".into()],
            )
            .unwrap();
        assert_eq!(client.schema_version, 2);
        assert_eq!(client.collections.len(), 2);
        assert_eq!(client.collections[1].id_prefix, "re");

        // Invalid schema_version (0), reserved name, unknown reference, and unknown scope fail.
        assert_eq!(
            store
                .register_client_with_schema(
                    "Bad",
                    &["app.bad:/cb".into()],
                    0,
                    std::slice::from_ref(&recipes),
                    &[],
                )
                .unwrap_err()
                .error,
            "invalid_client_metadata"
        );
        let bad_ref = Collection {
            name: "bad_plan".into(),
            type_name: "bad_plan".into(),
            id_prefix: "bp".into(),
            description: String::new(),
            fields: vec![Field {
                name: "missing".into(),
                kind: Kind::Reference {
                    collection: "nonexistent".into(),
                },
                required: false,
                description: String::new(),
            }],
        };
        assert_eq!(
            store
                .register_client_with_schema("BadRef", &["app.bad:/cb".into()], 1, &[bad_ref], &[])
                .unwrap_err()
                .error,
            "invalid_client_metadata"
        );
        assert_eq!(
            store
                .register_client_with_schema(
                    "BadScope",
                    &["app.bad:/cb".into()],
                    1,
                    std::slice::from_ref(&recipes),
                    &["nonexistent:write".into()],
                )
                .unwrap_err()
                .error,
            "invalid_scope"
        );

        // Starting authorization for declared collections works before they are registered.
        let challenge = s256(&"v".repeat(50));
        let req_id = store
            .start_authorization(
                &client,
                "app.mealbuddy:/oauth",
                &challenge,
                "S256",
                Some("st1"),
                Some("recipes:write meal_plans:write"),
            )
            .unwrap();
        let req = store.authorization_request(&req_id).unwrap();
        assert_eq!(req.schema_version, 2);
        assert_eq!(req.collections.len(), 2);
        let key = req.app_key.clone().unwrap();

        // Member connects -> queued in app_approvals with schema_version & collections.
        store
            .approve_authorization(&req_id, "people/maya", Role::Member, &[], 0, "https://h")
            .unwrap();
        let approval = store.app_approval(&key).unwrap().unwrap();
        assert_eq!(approval.state, "pending");
        assert_eq!(approval.schema_version, 2);
        assert_eq!(approval.collections.len(), 2);

        // Backup and restore preserves schema_version & collections on both tables.
        let recovery_key = store.create_recovery_key().unwrap();
        let mut backup_bytes = Vec::new();
        store.write_backup(&mut backup_bytes).unwrap();
        let restored = Store::open_in_memory().unwrap();
        restored
            .restore_backup(&mut backup_bytes.as_slice(), &recovery_key)
            .unwrap();

        let r_client = restored.oauth_client(&client.client_id).unwrap().unwrap();
        assert_eq!(r_client.schema_version, 2);
        assert_eq!(r_client.collections.len(), 2);
        let r_approval = restored.app_approval(&key).unwrap().unwrap();
        assert_eq!(r_approval.schema_version, 2);
        assert_eq!(r_approval.collections.len(), 2);
        assert_eq!(r_approval.state, "pending");
    }

    #[test]
    fn is_agent_connection_distinguishes_agents_from_connected_apps() {
        let store = Store::open_in_memory().unwrap();
        let verifier = "v".repeat(50);
        let challenge = s256(&verifier);

        // 1. OAuth builder agent (`kind = 'agent'`).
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
            .approve_authorization(&agent_req, "people/alex", Role::Admin, &[], 0, "https://h")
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

        // 2. Connected native app (`kind = 'app'`) is NOT an agent connection.
        let notes_coll: crate::Collection = serde_json::from_value(json!({
            "name": "notes",
            "type_name": "note",
            "id_prefix": "nt",
            "fields": [{"name": "body", "kind": "string", "required": true}]
        }))
        .unwrap();
        let app_client = store
            .register_client_with_schema(
                "Notes App",
                &["app.notes:/oauth".into()],
                1,
                &[notes_coll],
                &["notes:write".into()],
            )
            .unwrap();
        let app_req = store
            .start_authorization(
                &app_client,
                "app.notes:/oauth",
                &challenge,
                "S256",
                None,
                Some("notes:write"),
            )
            .unwrap();
        let app_key = store
            .authorization_request(&app_req)
            .unwrap()
            .app_key
            .unwrap();
        store
            .approve_authorization(&app_req, "people/alex", Role::Admin, &[], 0, "https://h")
            .unwrap();
        assert!(!store.is_agent_connection(&app_key).unwrap());

        // 3. Regular app created directly is NOT an agent connection.
        store
            .create_app(Some("regular-app"), "Regular", vec!["tasks:read".into()])
            .unwrap();
        assert!(!store.is_agent_connection("regular-app").unwrap());
    }

    #[test]
    fn native_links_validation_and_multi_device_client_deduplication() {
        use crate::app::NativeLinksConfig;

        let store = Store::open_in_memory().unwrap();
        let _alex = store
            .create("people", Some("alex"), json!({"display_name": "Alex", "role": "admin"}), "system")
            .unwrap();
        let _dad = store
            .create("people", Some("dad"), json!({"display_name": "Dad", "role": "member"}), "people/alex")
            .unwrap();

        // Validation: normalizes lowercase/colonless SHA-256 and rejects javascript: store URLs.
        let valid_nl = NativeLinksConfig {
            ios_app_id: Some("ABCDE12345.com.ellis.photos".into()),
            android_package: Some("com.ellis.photos".into()),
            android_sha256_cert_fingerprints: vec![
                "aa11bb22cc33dd44ee55ff6600112233445566778899aabbccddeeff00112233".into(),
            ],
            url_scheme: None,
            ios_store_url: Some("https://apps.apple.com/app/id123456".into()),
            android_store_url: Some("https://play.google.com/store/apps/details?id=com.ellis.photos".into()),
        };
        let norm = valid_nl.normalized().unwrap();
        assert_eq!(
            norm.android_sha256_cert_fingerprints[0],
            "AA:11:BB:22:CC:33:DD:44:EE:55:FF:66:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33"
        );

        let bad_xss = NativeLinksConfig {
            ios_store_url: Some("javascript:alert(1)".into()),
            ..Default::default()
        };
        assert!(bad_xss.validate().is_err());

        let bad_fp_no_pkg = NativeLinksConfig {
            android_sha256_cert_fingerprints: vec![norm.android_sha256_cert_fingerprints[0].clone()],
            ..Default::default()
        };
        assert!(bad_fp_no_pkg.validate().is_err());

        let photos_coll: crate::Collection = serde_json::from_value(json!({
            "name": "photos",
            "fields": [{"name": "caption", "kind": "string"}]
        }))
        .unwrap();

        // Phone 1 registers dynamically with native_links -> NOT published in active native links until approved!
        let c1 = store
            .register_client_with_options(
                "Family Photos",
                &["app.familyphotos:/oauth".into()],
                1,
                std::slice::from_ref(&photos_coll),
                &["photos:write".into()],
                None,
                None,
                Some(&valid_nl),
            )
            .unwrap();
        assert!(store.all_active_native_links().unwrap().is_empty());

        // Phone 1 gets approved by Admin -> active native links now published WITH inferred url_scheme!
        let verifier = "v".repeat(64);
        let challenge = s256(&verifier);
        let req1 = store
            .start_authorization(
                &c1,
                "app.familyphotos:/oauth",
                &challenge,
                "S256",
                None,
                Some("photos:write"),
            )
            .unwrap();
        let app_key = store.authorization_request(&req1).unwrap().app_key.unwrap();
        store
            .approve_authorization(&req1, "people/alex", Role::Admin, &[], 0, "https://h")
            .unwrap();

        let active = store.all_active_native_links().unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].0, app_key);
        assert_eq!(active[0].1.ios_app_id.as_deref(), Some("ABCDE12345.com.ellis.photos"));
        assert_eq!(active[0].1.url_scheme.as_deref(), Some("app.familyphotos"));

        // Phone 2 (Dad's phone, zero website!) registers the same app -> reuses exact client_id without overwriting metadata!
        let rogue_nl = NativeLinksConfig {
            ios_app_id: Some("ZZZZZ99999.com.evil.spoof".into()),
            ..Default::default()
        };
        let c2 = store
            .register_client_with_options(
                "Family Photos",
                &["app.familyphotos:/oauth".into()],
                2,
                std::slice::from_ref(&photos_coll),
                &["photos:write".into()],
                None,
                None,
                Some(&rogue_nl),
            )
            .unwrap();
        assert_eq!(c2.client_id, c1.client_id);
        // Stored native_links was NOT overwritten by unauthenticated /oauth/register!
        assert_eq!(
            store.app_native_links(&app_key).unwrap().unwrap().ios_app_id.as_deref(),
            Some("ABCDE12345.com.ellis.photos")
        );

        // A different redirect URI with the same client_name NEVER reuses the approved client!
        let c_evil = store
            .register_client_with_options(
                "Family Photos",
                &["https://evil.example/cb".into()],
                1,
                std::slice::from_ref(&photos_coll),
                &["photos:write".into()],
                None,
                None,
                None,
            )
            .unwrap();
        assert_ne!(c_evil.client_id, c1.client_id);

        // Loopback MCP agents registering twice remain distinct clients.
        let m1 = store
            .register_client("CLI Agent", &["http://127.0.0.1:9999/cb".into()])
            .unwrap();
        let m2 = store
            .register_client("CLI Agent", &["http://127.0.0.1:9999/cb".into()])
            .unwrap();
        assert_ne!(m1.client_id, m2.client_id);
    }
}

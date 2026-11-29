//! Apps that connect to a Homestead with OAuth, like a chore app on
//! someone's phone. Agents connect the same way (see `oauth`), but build
//! rather than use the family's records.
//!
//! - **Who the app is.** A native app can register dynamically during sign-in
//!   with its own `schema_version` and `collections` (no website required). A
//!   published web/mobile app may also identify itself with an HTTPS Client ID
//!   Metadata Document containing its name, redirect addresses, and optional
//!   `homestead` permissions/schemas.
//! - **Approval.** Each app is approved once for the household, by an admin.
//!   The household's app (`apps/{key}`) holds what was approved; until then
//!   it holds nothing, so a connection made by a member works but can't
//!   reach records yet, and the app shows that it's waiting. Asking for
//!   more later works the same way.
//! - **Acting for someone.** A connection's tokens act as
//!   `apps/{key}@{person}`: the app's approved permissions, never more than
//!   the person could do themselves.

use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::access::AccessPolicy;
use crate::app::{AiManifestConfig, NativeLinksConfig};
use crate::bindings::{self, CollectionResolution, OverlapSuggestion};
use crate::schema::{self, Collection};
use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS app_approvals (
    app_key        TEXT PRIMARY KEY,
    client_id      TEXT NOT NULL,
    display_name   TEXT NOT NULL,
    scopes         TEXT NOT NULL,
    extensions     TEXT NOT NULL,
    approved       TEXT NOT NULL DEFAULT '[]',
    state          TEXT NOT NULL,
    requested_by   TEXT NOT NULL,
    decided_by     TEXT,
    create_time    TEXT NOT NULL,
    decide_time    TEXT,
    schema_version INTEGER NOT NULL DEFAULT 1,
    collections    TEXT NOT NULL DEFAULT '[]',
    ai             TEXT,
    native_links   TEXT
);
CREATE TABLE IF NOT EXISTS app_native_links (
    app_id      TEXT PRIMARY KEY,
    config      TEXT NOT NULL,
    update_time TEXT NOT NULL
);
"#;

fn default_schema_version() -> u32 {
    1
}

/// Permissions a connected app may ask for (syntax check).
pub fn check_app_scopes(scopes: &[String]) -> Result<()> {
    if scopes.is_empty() {
        return Err(Error::invalid("an app needs at least one permission"));
    }
    for s in scopes {
        let (coll, level) = s
            .split_once(':')
            .ok_or_else(|| Error::invalid(format!("\"{s}\" isn't a permission")))?;
        match (coll, level) {
            ("blobs", "read" | "write" | "read_referenced" | "write_referenced")
            | ("ai", "use" | "vision")
            | ("grants", "manage")
            | ("groups", "read" | "write")
            | ("invites", "create_guest") => {}
            ("ai", _) => return Err(Error::invalid(format!("\"{s}\" isn't a valid AI permission"))),
            ("*" | "proposals" | "sandboxes" | "schema" | "grants" | "groups" | "invites", _) => {
                return Err(Error::invalid(format!("apps can't ask for {s}")))
            }
            (c, "read" | "extend" | "write" | "share") => {
                if !schema::is_valid_collection_ref(c) {
                    return Err(Error::invalid(format!(
                        "\"{c}\" isn't a valid collection name"
                    )));
                }
            }
            _ => return Err(Error::invalid(format!("\"{s}\" isn't a permission"))),
        }
    }
    Ok(())
}

/// Validates app scopes against the app's declared `collections`, platform
/// primitives (`"people"`, `"blobs"`, `"ai"`, `"grants"`, `"groups"`, `"invites"`),
/// and already registered household collections.
pub fn check_app_scopes_for(
    scopes: &[String],
    declared: &[Collection],
    registered: &[String],
) -> Result<()> {
    check_app_scopes(scopes)?;
    for s in scopes {
        let (coll, _) = s.split_once(':').expect("checked by check_app_scopes");
        if matches!(coll, "people" | "blobs" | "ai" | "grants" | "groups" | "invites") {
            continue;
        }
        let known =
            declared.iter().any(|c| c.name == coll) || registered.iter().any(|r| r == coll);
        if !known {
            return Err(Error::invalid(format!(
                "\"{coll}\" isn't declared by this app or registered on this Homestead"
            )));
        }
    }
    Ok(())
}

/// Plain words for permissions, as on the install screen.
pub fn describe_scopes(scopes: &[String], extensions: &[String]) -> Vec<String> {
    let manifest: crate::app::Manifest = serde_json::from_value(json!({
        "manifest_version": 1, "id": "x", "display_name": "x", "version": "1.0.0",
        "permissions": scopes, "extensions": extensions,
    }))
    .expect("manifest");
    manifest.permission_summary()
}

/// A Client ID Metadata Document, as an app publishes it.
#[derive(Debug, Clone, Deserialize)]
pub struct ClientDocument {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    #[serde(default)]
    pub client_uri: Option<String>,
    #[serde(default)]
    pub logo_uri: Option<String>,
    #[serde(default)]
    pub homestead: HomesteadSection,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HomesteadSection {
    /// The most the app may ask for, such as `tasks:write`.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// `ext` namespaces it keeps its own fields in.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Declared app schema version (defaults to 1).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Optional collections declared by this app.
    #[serde(default)]
    pub collections: Vec<Collection>,
    /// Optional Homestead AI metadata declared by this app.
    #[serde(default)]
    pub ai: Option<AiManifestConfig>,
    /// Optional declarative access policy declared by this app.
    #[serde(default)]
    pub access: Option<AccessPolicy>,
    /// Optional native Universal Links / App Links / custom-scheme metadata.
    #[serde(default)]
    pub native_links: Option<NativeLinksConfig>,
}

impl Default for HomesteadSection {
    fn default() -> Self {
        Self {
            permissions: Vec::new(),
            extensions: Vec::new(),
            schema_version: 1,
            collections: Vec::new(),
            ai: None,
            access: None,
            native_links: None,
        }
    }
}

/// Validates and normalizes a batch of declared collections. When `registered`
/// is `Some(...)`, every `Reference` target must be `"people"`, `"blobs"`, in
/// the declared batch, or in `registered`.
pub(crate) fn validate_declared_collections_against(
    schema_version: u32,
    collections: &[Collection],
    registered: Option<&HashSet<String>>,
) -> Result<Vec<Collection>> {
    if schema_version < 1 {
        return Err(Error::invalid("schema_version must be at least 1"));
    }
    let mut normalized = Vec::with_capacity(collections.len());
    let mut declared_names = HashSet::with_capacity(collections.len());
    for coll in collections {
        let spec = schema::normalize_collection_spec(coll)?;
        if !declared_names.insert(spec.name.clone()) {
            return Err(Error::invalid(format!(
                "collection \"{}\" is declared more than once",
                spec.name
            )));
        }
        normalized.push(spec);
    }
    for coll in &normalized {
        for target in schema::reference_targets(coll) {
            if target == "people" || target == "blobs" || declared_names.contains(target) {
                continue;
            }
            if let Some(reg) = registered {
                if !reg.contains(target) {
                    return Err(Error::invalid(format!(
                        "collection \"{}\" references unknown collection \"{target}\"",
                        coll.name
                    )));
                }
            } else if !schema::is_valid_collection_ref(target) {
                return Err(Error::invalid(format!(
                    "collection \"{}\" references invalid collection \"{target}\"",
                    coll.name
                )));
            }
        }
    }
    Ok(normalized)
}

/// Checks a fetched document against the URL it came from.
pub fn parse_document(url: &str, body: &[u8]) -> Result<ClientDocument> {
    let mut doc: ClientDocument = serde_json::from_slice(body)
        .map_err(|e| Error::invalid(format!("the app's description at {url} isn't valid: {e}")))?;
    if doc.client_id != url {
        return Err(Error::invalid(format!(
            "the app's description at {url} names a different client_id"
        )));
    }
    let name = doc.client_name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(Error::invalid(
            "the app's client_name must be 1-80 characters",
        ));
    }
    if doc.redirect_uris.is_empty()
        || doc.redirect_uris.len() > 5
        || !doc
            .redirect_uris
            .iter()
            .all(|u| crate::oauth::redirect_ok(u))
    {
        return Err(Error::invalid(
            "the app's redirect_uris must be 1-5 https, loopback or app (com.example.app:/path) addresses",
        ));
    }
    doc.homestead.collections = validate_declared_collections_against(
        doc.homestead.schema_version,
        &doc.homestead.collections,
        None,
    )?;
    if !doc.homestead.permissions.is_empty() {
        check_app_scopes(&doc.homestead.permissions)?;
    }
    if let Some(ai) = &doc.homestead.ai {
        ai.validate()?;
    }
    if let Some(access) = &doc.homestead.access {
        access.validate(&doc.homestead.collections)?;
    }
    if let Some(nl) = &doc.homestead.native_links {
        doc.homestead.native_links = Some(nl.normalized()?);
    }
    for ns in &doc.homestead.extensions {
        if !schema::is_namespace(ns) {
            return Err(Error::invalid(format!(
                "\"{ns}\" isn't a valid extension name"
            )));
        }
    }
    Ok(doc)
}

/// The app's deterministic ID inside this Homestead: from where it's published
/// (`https://chorely.app/homestead.json` -> `chorely-app`), or from its name
/// plus a stable hash suffix of `client_id` for dynamically registered apps.
pub fn app_key(client_id: &str, name: &str) -> String {
    let source = match client_id
        .strip_prefix("https://")
        .or(client_id.strip_prefix("http://"))
    {
        Some(rest) => {
            let mut parts: Vec<&str> = rest.split('/').collect();
            parts.pop(); // the document's own file name
            parts.join("-").split(':').next().unwrap_or("").to_string()
        }
        None => name.to_string(),
    };
    let mut slug = String::new();
    for c in source.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let mut slug: String = slug.trim_matches('-').chars().take(40).collect();
    slug = slug.trim_end_matches('-').to_string();
    if !slug.starts_with(|c: char| c.is_ascii_lowercase()) {
        slug = format!("app-{slug}");
    }
    if !client_id.starts_with("http") {
        let digest = Sha256::digest(client_id.as_bytes());
        slug = format!("{slug}-{:02x}{:02x}{:02x}", digest[0], digest[1], digest[2]);
    }
    slug
}

/// An app's standing with the household.
#[derive(Debug, Clone, Serialize)]
pub struct Approval {
    pub path: String,
    pub app_key: String,
    pub app: String,
    pub client_id: String,
    pub display_name: String,
    /// What it asks for, in plain words.
    pub permissions: Vec<String>,
    pub scopes: Vec<String>,
    /// What an admin has allowed so far.
    pub approved_scopes: Vec<String>,
    /// `pending`, `approved` or `declined`.
    pub state: String,
    pub requested_by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    pub create_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decide_time: Option<String>,
    pub schema_version: u32,
    #[serde(default)]
    pub collections: Vec<Collection>,
    #[serde(default)]
    pub overlap_suggestions: Vec<OverlapSuggestion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiManifestConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<AccessPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_links: Option<NativeLinksConfig>,
}

/// What a request needs from the household before the app can work.
pub(crate) fn covers(approved: &[String], wanted: &[String]) -> bool {
    wanted.iter().all(|w| approved.contains(w))
}

fn effective_extensions(
    app_key: &str,
    extensions: &[String],
    collections: &[Collection],
) -> Vec<String> {
    let mut out = extensions.to_vec();
    if out.is_empty() || !collections.is_empty() {
        let default_ns = bindings::sanitize_namespace(app_key);
        if !out.iter().any(|e| e == &default_ns) {
            out.push(default_ns);
        }
    }
    out
}

fn check_extensions_free_conn(
    conn: &Connection,
    app_key: &str,
    extensions: &[String],
) -> Result<()> {
    let mut stmt =
        conn.prepare("SELECT id, extensions FROM apps WHERE delete_time IS NULL AND id != ?1")?;
    let rows = stmt.query_map(params![app_key], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (other_id, ext_raw) = row?;
        let other_ext: Vec<String> = serde_json::from_str(&ext_raw).unwrap_or_default();
        if let Some(ns) = extensions.iter().find(|n| other_ext.contains(n)) {
            return Err(Error::AlreadyExists(format!(
                "ext.{ns} belongs to apps/{other_id}; the app can't be allowed while it does"
            )));
        }
    }
    Ok(())
}

fn upsert_connected_app_conn(
    conn: &Connection,
    id: &str,
    name: &str,
    scopes: &[String],
    extensions: &[String],
) -> Result<()> {
    ids::validate(id)?;
    conn.execute(
        "INSERT INTO apps (id, display_name, scopes, extensions, version, create_time)
         VALUES (?1, ?2, ?3, ?4, NULL, ?5)
         ON CONFLICT (id) DO UPDATE SET display_name = excluded.display_name, scopes = excluded.scopes,
           extensions = excluded.extensions, delete_time = NULL",
        params![
            id,
            name,
            serde_json::to_string(scopes).expect("json"),
            serde_json::to_string(extensions).expect("json"),
            timefmt::now()
        ],
    )?;
    Ok(())
}

/// Saves or deletes an active app's native deep-link metadata inside an open
/// transaction. Only call for installed or admin-approved apps.
pub(crate) fn save_app_native_links_conn(
    conn: &Connection,
    app_id: &str,
    cfg: Option<&NativeLinksConfig>,
) -> Result<()> {
    match cfg.filter(|c| !c.is_empty()) {
        Some(c) => {
            let norm = c.normalized()?;
            let raw = serde_json::to_string(&norm)
                .map_err(|e| Error::Internal(format!("can't serialize native_links: {e}")))?;
            conn.execute(
                "INSERT INTO app_native_links (app_id, config, update_time)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT (app_id) DO UPDATE SET config = excluded.config, update_time = excluded.update_time",
                params![app_id, raw, timefmt::now()],
            )?;
        }
        None => {
            conn.execute("DELETE FROM app_native_links WHERE app_id = ?1", params![app_id])?;
        }
    }
    Ok(())
}

fn effective_native_links(
    declared: Option<&NativeLinksConfig>,
    redirect_uris: &[String],
) -> Option<NativeLinksConfig> {
    let mut cfg = declared.cloned().unwrap_or_default();
    if cfg.url_scheme.is_none() {
        cfg.url_scheme = NativeLinksConfig::infer_scheme_from_redirects(redirect_uris);
    }
    if cfg.is_empty() {
        None
    } else {
        Some(cfg)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn request_app_conn(
    conn: &Connection,
    app_key: &str,
    client_id: &str,
    name: &str,
    scopes: &[String],
    extensions: &[String],
    schema_version: u32,
    collections: &[Collection],
    ai: Option<&AiManifestConfig>,
    access: Option<&AccessPolicy>,
    native_links: Option<&NativeLinksConfig>,
    redirect_uris: &[String],
    person: &str,
    admin: bool,
    resolutions: &HashMap<String, CollectionResolution>,
) -> Result<()> {
    let existing: Option<(String, String, String)> = conn
        .query_row(
            "SELECT client_id, state, approved FROM app_approvals WHERE app_key = ?1",
            params![app_key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let app_exists: bool = conn
        .query_row(
            "SELECT 1 FROM apps WHERE id = ?1 AND delete_time IS NULL",
            params![app_key],
            |_| Ok(()),
        )
        .optional()?
        .is_some();

    if let Some((ref existing_cid, _, _)) = existing {
        if existing_cid != client_id {
            return Err(Error::AlreadyExists(format!(
                "apps/{app_key} is a different app"
            )));
        }
    } else if app_exists {
        return Err(Error::AlreadyExists(format!(
            "apps/{app_key} already exists; the app needs a different address"
        )));
    }

    let approved: Vec<String> = existing
        .as_ref()
        .map(|(_, _, raw)| serde_json::from_str(raw).unwrap_or_default())
        .unwrap_or_default();

    let schema_provisioned = if collections.is_empty() {
        true
    } else {
        conn.query_row(
            "SELECT 1 FROM app_schemas WHERE app_id = ?1 AND schema_version = ?2",
            params![app_key, schema_version],
            |_| Ok(()),
        )
        .optional()?
        .is_some()
    };

    let already = existing
        .as_ref()
        .is_some_and(|(_, state, _)| state == "approved")
        && covers(&approved, scopes)
        && app_exists
        && schema_provisioned;
    if already {
        return Ok(());
    }

    let eff_ext = if admin {
        let e = effective_extensions(app_key, extensions, collections);
        check_extensions_free_conn(conn, app_key, &e)?;
        e
    } else {
        extensions.to_vec()
    };

    let union: Vec<String> = {
        let mut u = approved.clone();
        for s in scopes {
            if !u.contains(s) {
                u.push(s.clone());
            }
        }
        u
    };
    let now = timefmt::now();
    let (state, granted, decided_by) = if admin {
        ("approved", union.clone(), Some(person))
    } else {
        ("pending", approved.clone(), None)
    };
    let colls_json = serde_json::to_string(collections)
        .map_err(|e| Error::Internal(format!("can't serialize collections: {e}")))?;
    let ai_json = ai
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| Error::Internal(format!("can't serialize ai config: {e}")))?;
    let access_json = access
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| Error::Internal(format!("can't serialize access policy: {e}")))?;
    let eff_links = effective_native_links(native_links, redirect_uris);
    let native_links_json = eff_links
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| Error::Internal(format!("can't serialize native_links: {e}")))?;

    conn.execute(
        "INSERT INTO app_approvals (app_key, client_id, display_name, scopes, extensions, approved, state, requested_by, decided_by, create_time, decide_time, schema_version, collections, ai, access_policy, native_links)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, CASE WHEN ?9 IS NULL THEN NULL ELSE ?10 END, ?11, ?12, ?13, ?14, ?15)
         ON CONFLICT (app_key) DO UPDATE SET display_name = excluded.display_name, scopes = excluded.scopes,
           extensions = excluded.extensions, approved = excluded.approved, state = excluded.state,
           requested_by = excluded.requested_by, decided_by = excluded.decided_by,
           create_time = excluded.create_time, decide_time = excluded.decide_time,
           schema_version = excluded.schema_version, collections = excluded.collections,
           ai = COALESCE(excluded.ai, app_approvals.ai),
           access_policy = COALESCE(excluded.access_policy, app_approvals.access_policy),
           native_links = COALESCE(excluded.native_links, app_approvals.native_links)",
        params![
            app_key,
            client_id,
            name,
            serde_json::to_string(&union).expect("json"),
            serde_json::to_string(&eff_ext).expect("json"),
            serde_json::to_string(&granted).expect("json"),
            state,
            person,
            decided_by,
            now,
            schema_version,
            colls_json,
            ai_json,
            access_json,
            native_links_json,
        ],
    )?;
    upsert_connected_app_conn(conn, app_key, name, &granted, &eff_ext)?;

    if admin {
        if !collections.is_empty() {
            bindings::save_app_schema_conn(conn, app_key, schema_version, collections)?;
            bindings::provision_app_collections_conn(
                conn,
                app_key,
                schema_version,
                collections,
                resolutions,
                person,
            )?;
        } else if !resolutions.is_empty() {
            return Err(Error::invalid(
                "collection_resolutions provided for an app that declares no collections",
            ));
        }
        if let Some(acc) = access {
            Store::save_app_access_policy_conn(conn, app_key, schema_version, acc)?;
            Store::apply_app_member_default_conn(conn, app_key, acc)?;
        }
        if let Some(ref nl) = eff_links {
            save_app_native_links_conn(conn, app_key, Some(nl))?;
        }
        if ai.is_some()
            || granted
                .iter()
                .any(|s| s == "ai:use" || s == "ai:vision")
        {
            let default_local_only = ai.is_some_and(|a| a.default_local_only);
            crate::ai::init_app_ai_policy_if_absent_conn(conn, app_key, default_local_only)?;
        }
    }
    Ok(())
}

impl Store {
    /// Validates a batch of declared collections against this Homestead's
    /// registered collections.
    pub(crate) fn validate_declared_collections(
        &self,
        schema_version: u32,
        collections: &[Collection],
    ) -> Result<Vec<Collection>> {
        let registered: HashSet<String> = self
            .collections()?
            .into_iter()
            .map(|c| c.name)
            .collect();
        validate_declared_collections_against(schema_version, collections, Some(&registered))
    }

    /// Saves (or refreshes) a client from its metadata document.
    pub fn save_document_client(&self, doc: &ClientDocument) -> Result<()> {
        let colls_json = serde_json::to_string(&doc.homestead.collections)
            .map_err(|e| Error::Internal(format!("can't serialize collections: {e}")))?;
        let ai_json = doc
            .homestead
            .ai
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("can't serialize ai config: {e}")))?;
        let access_json = doc
            .homestead
            .access
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("can't serialize access policy: {e}")))?;
        let native_links_json = doc
            .homestead
            .native_links
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("can't serialize native_links: {e}")))?;
        self.conn().execute(
            "INSERT INTO oauth_clients (id, name, redirect_uris, create_time, verified, logo_uri, client_uri, permissions, extensions, fetch_time, schema_version, collections, ai, access_policy, native_links)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?8, ?4, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, redirect_uris = excluded.redirect_uris,
               verified = 1, logo_uri = excluded.logo_uri, client_uri = excluded.client_uri,
               permissions = excluded.permissions, extensions = excluded.extensions, fetch_time = excluded.fetch_time,
               schema_version = excluded.schema_version, collections = excluded.collections, ai = excluded.ai,
               access_policy = excluded.access_policy, native_links = excluded.native_links",
            params![
                doc.client_id,
                doc.client_name.trim(),
                serde_json::to_string(&doc.redirect_uris).expect("json"),
                timefmt::now(),
                doc.logo_uri,
                doc.client_uri,
                serde_json::to_string(&doc.homestead.permissions).expect("json"),
                serde_json::to_string(&doc.homestead.extensions).expect("json"),
                doc.homestead.schema_version,
                colls_json,
                ai_json,
                access_json,
                native_links_json,
            ],
        )?;
        Ok(())
    }

    /// Reads an active app's persisted native deep-link configuration.
    pub fn app_native_links(&self, app_id: &str) -> Result<Option<NativeLinksConfig>> {
        let raw: Option<String> = self
            .conn()
            .query_row(
                "SELECT nl.config
                 FROM app_native_links nl
                 JOIN apps a ON a.id = nl.app_id
                 WHERE nl.app_id = ?1 AND a.delete_time IS NULL",
                params![app_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
    }

    /// Sets (or clears, if `None` / empty) an active app's native deep-link
    /// configuration (Universal Links, App Links, custom URL scheme, store URLs).
    pub fn set_app_native_links(
        &self,
        app_id: &str,
        cfg: Option<&NativeLinksConfig>,
    ) -> Result<Option<NativeLinksConfig>> {
        let _app = self.app(app_id)?;
        let normalized = match cfg {
            Some(c) => {
                let norm = c.normalized()?;
                if norm.is_empty() {
                    None
                } else {
                    Some(norm)
                }
            }
            None => None,
        };
        let conn = self.conn();
        save_app_native_links_conn(&conn, app_id, normalized.as_ref())?;
        Ok(normalized)
    }

    /// Lists `(app_id, NativeLinksConfig)` for all active (approved/installed)
    /// apps, ordered deterministically by `app_id`.
    pub fn all_active_native_links(&self) -> Result<Vec<(String, NativeLinksConfig)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT nl.app_id, nl.config
             FROM app_native_links nl
             JOIN apps a ON a.id = nl.app_id
             WHERE a.delete_time IS NULL
             ORDER BY nl.app_id ASC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (app_id, raw) = row?;
            if let Ok(cfg) = serde_json::from_str::<NativeLinksConfig>(&raw) {
                if !cfg.is_empty() {
                    out.push((app_id, cfg));
                }
            }
        }
        Ok(out)
    }

    /// When a document client was last fetched, if ever.
    pub fn document_fetch_time(&self, client_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT fetch_time FROM oauth_clients WHERE id = ?1 AND verified = 1",
                params![client_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten())
    }

    pub fn app_approval(&self, app_key: &str) -> Result<Option<Approval>> {
        Ok(self
            .app_approvals(None)?
            .into_iter()
            .find(|a| a.app_key == app_key))
    }

    /// Apps and their standing: all, or those in one state. Pending approvals
    /// with declared collections include computed `overlap_suggestions`.
    pub fn app_approvals(&self, state: Option<&str>) -> Result<Vec<Approval>> {
        let mut out: Vec<Approval> = {
            let conn = self.conn();
            let mut stmt = conn.prepare(
                "SELECT app_key, client_id, display_name, scopes, extensions, approved, state,
                        requested_by, decided_by, create_time, decide_time, schema_version, collections, ai, access_policy, native_links
                 FROM app_approvals WHERE ?1 IS NULL OR state = ?1 ORDER BY create_time DESC",
            )?;
            let rows = stmt.query_map(params![state], |r| {
                let key: String = r.get(0)?;
                let scopes: Vec<String> =
                    serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default();
                let ext: Vec<String> =
                    serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default();
                let schema_version: u32 = r.get(11)?;
                let collections: Vec<Collection> =
                    serde_json::from_str(&r.get::<_, String>(12)?).unwrap_or_default();
                let ai: Option<AiManifestConfig> = r
                    .get::<_, Option<String>>(13)?
                    .and_then(|s| serde_json::from_str(&s).ok());
                let access: Option<AccessPolicy> = r
                    .get::<_, Option<String>>(14)?
                    .and_then(|s| serde_json::from_str(&s).ok());
                let native_links: Option<NativeLinksConfig> = r
                    .get::<_, Option<String>>(15)?
                    .and_then(|s| serde_json::from_str(&s).ok());
                Ok(Approval {
                    path: format!("app-approvals/{key}"),
                    app: format!("apps/{key}"),
                    app_key: key,
                    client_id: r.get(1)?,
                    display_name: r.get(2)?,
                    permissions: describe_scopes(&scopes, &ext),
                    scopes,
                    approved_scopes: serde_json::from_str(&r.get::<_, String>(5)?)
                        .unwrap_or_default(),
                    state: r.get(6)?,
                    requested_by: r.get(7)?,
                    decided_by: r.get(8)?,
                    create_time: r.get(9)?,
                    decide_time: r.get(10)?,
                    schema_version: schema_version.max(1),
                    collections,
                    overlap_suggestions: Vec::new(),
                    ai,
                    access,
                    native_links,
                })
            })?;
            rows.collect::<std::result::Result<_, _>>()?
        };

        for approval in &mut out {
            if approval.state == "pending" && !approval.collections.is_empty() {
                approval.overlap_suggestions =
                    bindings::suggest_overlaps(self, &approval.app_key, &approval.collections)?;
            }
        }
        Ok(out)
    }

    /// An admin says yes or no to what an app asked for (using default
    /// `CreateDefault` collection provisioning).
    pub fn decide_app(&self, app_key: &str, approve: bool, admin: &str) -> Result<Approval> {
        self.decide_app_with_resolutions(app_key, approve, admin, &HashMap::new())
    }

    /// An admin says yes or no to what an app asked for, atomically
    /// provisioning declared collections, `app_collection_bindings`, and
    /// `app_schemas` using `resolutions` on approval.
    pub fn decide_app_with_resolutions(
        &self,
        app_key: &str,
        approve: bool,
        admin: &str,
        resolutions: &HashMap<String, CollectionResolution>,
    ) -> Result<Approval> {
        {
            let mut conn = self.conn();
            let tx = conn.transaction()?;

            type ApprovalRow = (
                String,
                String,
                String,
                String,
                u32,
                String,
                Option<String>,
                Option<String>,
                Option<String>,
            );
            let row: Option<ApprovalRow> = tx
                .query_row(
                    "SELECT display_name, scopes, extensions, approved, schema_version, collections, ai, access_policy, native_links
                     FROM app_approvals WHERE app_key = ?1",
                    params![app_key],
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
                display_name,
                scopes_raw,
                ext_raw,
                approved_raw,
                schema_version,
                colls_raw,
                ai_raw,
                access_raw,
                native_links_raw,
            ) = row.ok_or_else(|| Error::NotFound(format!("app-approvals/{app_key} not found")))?;

            let scopes: Vec<String> = serde_json::from_str(&scopes_raw).unwrap_or_default();
            let ext: Vec<String> = serde_json::from_str(&ext_raw).unwrap_or_default();
            let approved_scopes: Vec<String> =
                serde_json::from_str(&approved_raw).unwrap_or_default();
            let collections: Vec<Collection> =
                serde_json::from_str(&colls_raw).unwrap_or_default();
            let ai: Option<AiManifestConfig> = ai_raw.and_then(|s| serde_json::from_str(&s).ok());
            let access: Option<AccessPolicy> =
                access_raw.and_then(|s| serde_json::from_str(&s).ok());
            let native_links: Option<NativeLinksConfig> =
                native_links_raw.and_then(|s| serde_json::from_str(&s).ok());
            let schema_version = schema_version.max(1);

            let (granted, eff_ext) = if approve {
                let eff = effective_extensions(app_key, &ext, &collections);
                check_extensions_free_conn(&tx, app_key, &eff)?;
                (scopes, eff)
            } else {
                (approved_scopes, ext)
            };

            // Saying no to more keeps what was allowed before.
            let state = if approve || !granted.is_empty() {
                "approved"
            } else {
                "declined"
            };
            let now = timefmt::now();

            tx.execute(
                "UPDATE app_approvals
                 SET state = ?2,
                     approved = ?3,
                     scopes = CASE WHEN ?4 THEN scopes ELSE approved END,
                     extensions = ?5,
                     decided_by = ?6,
                     decide_time = ?7
                 WHERE app_key = ?1",
                params![
                    app_key,
                    state,
                    serde_json::to_string(&granted).expect("json"),
                    approve,
                    serde_json::to_string(&eff_ext).expect("json"),
                    admin,
                    now
                ],
            )?;

            upsert_connected_app_conn(&tx, app_key, &display_name, &granted, &eff_ext)?;

            if approve {
                if !collections.is_empty() {
                    bindings::save_app_schema_conn(&tx, app_key, schema_version, &collections)?;
                    bindings::provision_app_collections_conn(
                        &tx,
                        app_key,
                        schema_version,
                        &collections,
                        resolutions,
                        admin,
                    )?;
                } else if !resolutions.is_empty() {
                    return Err(Error::invalid(
                        "collection_resolutions provided for an app that declares no collections",
                    ));
                }
                if let Some(acc) = &access {
                    Store::save_app_access_policy_conn(&tx, app_key, schema_version, acc)?;
                    Store::apply_app_member_default_conn(&tx, app_key, acc)?;
                }
                if let Some(nl) = &native_links {
                    save_app_native_links_conn(&tx, app_key, Some(nl))?;
                }
                if ai.is_some()
                    || granted
                        .iter()
                        .any(|s| s == "ai:use" || s == "ai:vision")
                {
                    let default_local_only = ai.as_ref().is_some_and(|a| a.default_local_only);
                    crate::ai::init_app_ai_policy_if_absent_conn(&tx, app_key, default_local_only)?;
                }
            }

            tx.execute(
                "INSERT INTO auth_events (time, actor, action, target) VALUES (?1, ?2, ?3, ?4)",
                params![
                    now,
                    admin,
                    if approve { "app.approve" } else { "app.decline" },
                    format!("app-approvals/{app_key}"),
                ],
            )?;

            tx.commit()?;
        }

        self.app_approval(app_key)?
            .ok_or_else(|| Error::Internal("approval vanished".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{Field, Kind};

    #[test]
    fn keys_come_from_where_the_app_is_published_and_are_deterministic() {
        assert_eq!(
            app_key("https://chorely.app/homestead.json", "Chorely"),
            "chorely-app"
        );
        assert_eq!(
            app_key("https://example.com/apps/chores/client.json", "x"),
            "example-com-apps-chores"
        );
        assert_eq!(
            app_key("https://123.example/c.json", "x"),
            "app-123-example"
        );
        let own1 = app_key("hoc_abc123456789", "My Test App!");
        let own2 = app_key("hoc_abc123456789", "My Test App!");
        let other = app_key("hoc_different_client", "My Test App!");
        assert!(own1.starts_with("my-test-app-"), "{own1}");
        assert_eq!(own1, own2, "app_key must be deterministic for dynamic clients");
        assert_ne!(
            own1, other,
            "different client_ids with the same name must produce distinct app_keys"
        );
        ids::validate(&own1).expect("valid app id");
    }

    #[test]
    fn documents_must_match_their_address_and_support_schemas() {
        let url = "https://chorely.app/homestead.json";
        let good = json!({
            "client_id": url,
            "client_name": "Chorely",
            "redirect_uris": ["https://chorely.app/cb", "app.chorely:/oauth"],
            "homestead": {
                "permissions": ["chores:write"],
                "extensions": ["chorely"],
                "schema_version": 2,
                "collections": [{
                    "name": "chores",
                    "type_name": "chore",
                    "fields": [{"name": "label", "kind": "string", "required": true}]
                }]
            }
        });
        let parsed = parse_document(url, good.to_string().as_bytes()).unwrap();
        assert_eq!(parsed.homestead.schema_version, 2);
        assert_eq!(parsed.homestead.collections.len(), 1);
        assert_eq!(parsed.homestead.collections[0].id_prefix, "ch");

        let mut other = good.clone();
        other["client_id"] = "https://evil.example/homestead.json".into();
        assert!(parse_document(url, other.to_string().as_bytes()).is_err());
        let mut builder = good.clone();
        builder["homestead"]["permissions"] = json!(["sandboxes:write"]);
        assert!(parse_document(url, builder.to_string().as_bytes()).is_err());
        let mut web = good.clone();
        web["redirect_uris"] = json!(["javascript:alert(1)"]);
        assert!(parse_document(url, web.to_string().as_bytes()).is_err());
        let mut bad_ver = good;
        bad_ver["homestead"]["schema_version"] = json!(0);
        assert!(parse_document(url, bad_ver.to_string().as_bytes()).is_err());
    }

    #[test]
    fn check_app_scopes_for_accepts_declared_platform_and_registered_only() {
        let declared = vec![Collection {
            name: "recipes".into(),
            type_name: "recipe".into(),
            id_prefix: "rp".into(),
            description: String::new(),
            fields: vec![Field {
                name: "title".into(),
                kind: Kind::String,
                required: true,
                description: String::new(),
            }],
        }];
        let registered = vec!["people".into(), "tasks".into()];

        assert!(check_app_scopes_for(
            &[
                "recipes:write".into(),
                "tasks:read".into(),
                "people:read".into(),
                "blobs:write".into(),
            ],
            &declared,
            &registered,
        )
        .is_ok());

        assert!(check_app_scopes_for(
            &["unknown_domain:read".into()],
            &declared,
            &registered,
        )
        .is_err());

        assert!(check_app_scopes_for(&["*:read".into()], &declared, &registered).is_err());
    }
}

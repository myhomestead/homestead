//! Apps that connect to a Homestead with OAuth, like a chore app on
//! someone's phone. Agents connect the same way (see `oauth`), but build
//! rather than use the family's records.
//!
//! - **Who the app is.** A published app identifies itself with a Client ID
//!   Metadata Document: its `client_id` is an HTTPS URL serving a small JSON
//!   file with its name, redirect addresses and, under `homestead`, the most
//!   it may ask for. The hub fetches it, so "from chorely.app" is checked,
//!   not claimed. Apps in development register themselves instead, like
//!   agents, and show as unverified.
//! - **Approval.** Each app is approved once for the household, by an admin.
//!   The household's app (`apps/{key}`) holds what was approved; until then
//!   it holds nothing, so a connection made by a member works but can't
//!   reach records yet, and the app shows that it's waiting. Asking for
//!   more later works the same way.
//! - **Acting for someone.** A connection's tokens act as
//!   `apps/{key}@{person}`: the app's approved permissions, never more than
//!   the person could do themselves.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS app_approvals (
    app_key      TEXT PRIMARY KEY,
    client_id    TEXT NOT NULL,
    display_name TEXT NOT NULL,
    scopes       TEXT NOT NULL,
    extensions   TEXT NOT NULL,
    approved     TEXT NOT NULL DEFAULT '[]',
    state        TEXT NOT NULL,
    requested_by TEXT NOT NULL,
    decided_by   TEXT,
    create_time  TEXT NOT NULL,
    decide_time  TEXT
);
"#;

/// Permissions a connected app may ask for.
pub fn check_app_scopes(scopes: &[String]) -> Result<()> {
    if scopes.is_empty() {
        return Err(Error::invalid("an app needs at least one permission"));
    }
    for s in scopes {
        let (coll, level) = s
            .split_once(':')
            .ok_or_else(|| Error::invalid(format!("\"{s}\" isn't a permission")))?;
        match (coll, level) {
            ("blobs", "read" | "write") | ("notifications", "write") => {}
            ("*" | "proposals" | "sandboxes" | "schema", _) => {
                return Err(Error::invalid(format!("apps can't ask for {s}")))
            }
            (c, "read" | "extend" | "write") => {
                if !crate::schema::is_valid_collection_ref(c) {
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

#[derive(Debug, Clone, Default, Deserialize)]
pub struct HomesteadSection {
    /// The most the app may ask for, such as `tasks:write`.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// `ext` namespaces it keeps its own fields in.
    #[serde(default)]
    pub extensions: Vec<String>,
}

/// Checks a fetched document against the URL it came from.
pub fn parse_document(url: &str, body: &[u8]) -> Result<ClientDocument> {
    let doc: ClientDocument = serde_json::from_slice(body)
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
    if !doc.homestead.permissions.is_empty() {
        check_app_scopes(&doc.homestead.permissions)?;
    }
    for ns in &doc.homestead.extensions {
        if !crate::schema::is_namespace(ns) {
            return Err(Error::invalid(format!(
                "\"{ns}\" isn't a valid extension name"
            )));
        }
    }
    Ok(doc)
}

/// The app's name inside this Homestead: from where it's published
/// (`https://chorely.app/homestead.json` → `chorely-app`), or from its name
/// plus a random suffix for apps that registered themselves.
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
        slug = format!("{slug}-{}", ids::random(4));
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
}

/// What a request needs from the household before the app can work.
pub(crate) fn covers(approved: &[String], wanted: &[String]) -> bool {
    wanted.iter().all(|w| approved.contains(w))
}

impl Store {
    /// Saves (or refreshes) a client from its metadata document.
    pub fn save_document_client(&self, doc: &ClientDocument) -> Result<()> {
        self.conn().execute(
            "INSERT INTO oauth_clients (id, name, redirect_uris, create_time, verified, logo_uri, client_uri, permissions, extensions, fetch_time)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?8, ?4)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, redirect_uris = excluded.redirect_uris,
               verified = 1, logo_uri = excluded.logo_uri, client_uri = excluded.client_uri,
               permissions = excluded.permissions, extensions = excluded.extensions, fetch_time = excluded.fetch_time",
            params![
                doc.client_id,
                doc.client_name.trim(),
                serde_json::to_string(&doc.redirect_uris).expect("json"),
                timefmt::now(),
                doc.logo_uri,
                doc.client_uri,
                serde_json::to_string(&doc.homestead.permissions).expect("json"),
                serde_json::to_string(&doc.homestead.extensions).expect("json"),
            ],
        )?;
        Ok(())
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

    /// Apps and their standing: all, or those in one state.
    pub fn app_approvals(&self, state: Option<&str>) -> Result<Vec<Approval>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT app_key, client_id, display_name, scopes, extensions, approved, state, requested_by, decided_by, create_time, decide_time
             FROM app_approvals WHERE ?1 IS NULL OR state = ?1 ORDER BY create_time DESC",
        )?;
        let rows = stmt.query_map(params![state], |r| {
            let key: String = r.get(0)?;
            let scopes: Vec<String> =
                serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default();
            let ext: Vec<String> =
                serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default();
            Ok(Approval {
                path: format!("app-approvals/{key}"),
                app: format!("apps/{key}"),
                app_key: key,
                client_id: r.get(1)?,
                display_name: r.get(2)?,
                permissions: describe_scopes(&scopes, &ext),
                scopes,
                approved_scopes: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                state: r.get(6)?,
                requested_by: r.get(7)?,
                decided_by: r.get(8)?,
                create_time: r.get(9)?,
                decide_time: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Records that someone wants the app to have `scopes`. If an admin is
    /// the one asking, it's approved at once; otherwise it waits, and the
    /// household's app keeps only what was approved before.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request_app(
        &self,
        app_key: &str,
        client_id: &str,
        name: &str,
        scopes: &[String],
        extensions: &[String],
        person: &str,
        admin: bool,
    ) -> Result<Approval> {
        let existing = self.app_approval(app_key)?;
        if let Some(a) = &existing {
            if a.client_id != client_id {
                return Err(Error::AlreadyExists(format!(
                    "apps/{app_key} is a different app"
                )));
            }
        } else if let Ok(app) = self.app(app_key) {
            return Err(Error::AlreadyExists(format!(
                "{} already exists; the app needs a different address",
                app.path
            )));
        }
        let approved = existing
            .as_ref()
            .map(|a| a.approved_scopes.clone())
            .unwrap_or_default();
        let already = existing.as_ref().is_some_and(|a| a.state == "approved")
            && covers(&approved, scopes)
            && self.app(app_key).is_ok();
        if already {
            return Ok(existing.expect("checked"));
        }
        if admin {
            self.check_extensions_free(app_key, extensions)?;
        }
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
        self.conn().execute(
            "INSERT INTO app_approvals (app_key, client_id, display_name, scopes, extensions, approved, state, requested_by, decided_by, create_time, decide_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, CASE WHEN ?9 IS NULL THEN NULL ELSE ?10 END)
             ON CONFLICT (app_key) DO UPDATE SET display_name = excluded.display_name, scopes = excluded.scopes,
               extensions = excluded.extensions, approved = excluded.approved, state = excluded.state,
               requested_by = excluded.requested_by, decided_by = excluded.decided_by,
               create_time = excluded.create_time, decide_time = excluded.decide_time",
            params![
                app_key,
                client_id,
                name,
                serde_json::to_string(&union).expect("json"),
                serde_json::to_string(extensions).expect("json"),
                serde_json::to_string(&granted).expect("json"),
                state,
                person,
                decided_by,
                now
            ],
        )?;
        self.upsert_connected_app(app_key, name, &granted, extensions)?;
        let a = self
            .app_approval(app_key)?
            .ok_or_else(|| Error::Internal("approval vanished".into()))?;
        Ok(a)
    }

    fn check_extensions_free(&self, app_key: &str, extensions: &[String]) -> Result<()> {
        for other in self.apps()? {
            if other.id == app_key {
                continue;
            }
            if let Some(ns) = extensions.iter().find(|n| other.extensions.contains(n)) {
                return Err(Error::AlreadyExists(format!(
                    "ext.{ns} belongs to {}; the app can't be allowed while it does",
                    other.path
                )));
            }
        }
        Ok(())
    }

    /// An admin says yes or no to what an app asked for.
    pub fn decide_app(&self, app_key: &str, approve: bool, admin: &str) -> Result<Approval> {
        let a = self
            .app_approval(app_key)?
            .ok_or_else(|| Error::NotFound(format!("app-approvals/{app_key} not found")))?;
        let ext: Vec<String> = self
            .conn()
            .query_row(
                "SELECT extensions FROM app_approvals WHERE app_key = ?1",
                params![app_key],
                |r| r.get::<_, String>(0),
            )
            .map(|s| serde_json::from_str(&s).unwrap_or_default())?;
        let granted = if approve {
            self.check_extensions_free(app_key, &ext)?;
            a.scopes.clone()
        } else {
            a.approved_scopes.clone()
        };
        // Saying no to more keeps what was allowed before.
        let state = if approve || !granted.is_empty() {
            "approved"
        } else {
            "declined"
        };
        self.conn().execute(
            "UPDATE app_approvals SET state = ?2, approved = ?3, scopes = CASE WHEN ?4 THEN scopes ELSE approved END,
               decided_by = ?5, decide_time = ?6 WHERE app_key = ?1",
            params![
                app_key,
                state,
                serde_json::to_string(&granted).expect("json"),
                approve,
                admin,
                timefmt::now()
            ],
        )?;
        self.upsert_connected_app(app_key, &a.display_name, &granted, &ext)?;
        self.log_auth(
            admin,
            if approve {
                "app.approve"
            } else {
                "app.decline"
            },
            &format!("app-approvals/{app_key}"),
        )?;
        self.app_approval(app_key)?
            .ok_or_else(|| Error::Internal("approval vanished".into()))
    }

    /// Makes or restores the household's app for a connected app.
    fn upsert_connected_app(
        &self,
        id: &str,
        name: &str,
        scopes: &[String],
        extensions: &[String],
    ) -> Result<()> {
        ids::validate(id)?;
        self.conn().execute(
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_come_from_where_the_app_is_published() {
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
        let own = app_key("hoc_abc", "My Test App!");
        assert!(own.starts_with("my-test-app-"), "{own}");
    }

    #[test]
    fn documents_must_match_their_address() {
        let url = "https://chorely.app/homestead.json";
        let good = json!({"client_id": url, "client_name": "Chorely",
            "redirect_uris": ["https://chorely.app/cb", "app.chorely:/oauth"],
            "homestead": {"permissions": ["tasks:write"], "extensions": ["chorely"]}});
        assert!(parse_document(url, good.to_string().as_bytes()).is_ok());
        let mut other = good.clone();
        other["client_id"] = "https://evil.example/homestead.json".into();
        assert!(parse_document(url, other.to_string().as_bytes()).is_err());
        let mut builder = good.clone();
        builder["homestead"]["permissions"] = json!(["sandboxes:write"]);
        assert!(parse_document(url, builder.to_string().as_bytes()).is_err());
        let mut web = good;
        web["redirect_uris"] = json!(["javascript:alert(1)"]);
        assert!(parse_document(url, web.to_string().as_bytes()).is_err());
    }
}

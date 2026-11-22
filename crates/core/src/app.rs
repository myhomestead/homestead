//! App manifests: what an app is, what it asks for, and what it contains.
//!
//! An app bundle is a `manifest.json` plus files. A minimal manifest:
//!
//! ```json
//! {
//!   "manifest_version": 1,
//!   "id": "photo-digest",
//!   "display_name": "Photo Digest",
//!   "version": "1.0.0",
//!   "permissions": ["photos:read", "blobs:read"],
//!   "pages": {"entry": "index.html"},
//!   "handlers": [{"id": "send", "file": "send.js", "schedule": "0 9 * * SUN"}],
//!   "surfaces": [{"id": "weekly", "display_name": "This week's photos", "page": "weekly.html"}]
//! }
//! ```
//!
//! - `permissions` use the same scopes as app tokens (`photos:read`).
//! - `extensions` are the `ext.<namespace>` keys the app may write. It
//!   defaults to the app's ID with hyphens as underscores (`photo_digest`).
//!   An app can never change another app's extension fields.
//! - `handlers` are JavaScript files run in the hub's sandbox, on a cron
//!   `schedule`, on `triggers` (record changes), or when called.
//! - `surfaces` are pages the app can share with people by invite.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::auth::validate_scopes;
use crate::{ids, schema, Error, Result};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub manifest_version: u32,
    pub id: String,
    pub display_name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<Pages>,
    #[serde(default)]
    pub handlers: Vec<Handler>,
    #[serde(default)]
    pub surfaces: Vec<Surface>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Pages {
    pub entry: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Handler {
    pub id: String,
    pub file: String,
    /// Five-field cron schedule, in the hub's local time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<String>,
    #[serde(default)]
    pub triggers: Vec<Trigger>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Trigger {
    pub collection: String,
    /// Any of `create`, `update`, `delete`.
    pub on: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Surface {
    pub id: String,
    pub display_name: String,
    pub page: String,
}

/// A bundle's files, by path inside the bundle.
pub type Files = BTreeMap<String, Vec<u8>>;

/// The extension namespace an app gets when it names none.
pub fn default_namespace(app_id: &str) -> String {
    app_id.replace('-', "_")
}

fn check_file_path(path: &str) -> Result<()> {
    let ok = !path.is_empty()
        && path.len() <= 200
        && !path.starts_with('/')
        && path.split('/').all(|seg| {
            !seg.is_empty()
                && seg != "."
                && seg != ".."
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        });
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "file path \"{path}\" must be relative, like web/index.html, with letters, digits, - _ and ."
        )))
    }
}

fn check_semver(v: &str) -> Result<()> {
    let parts: Vec<&str> = v.split('.').collect();
    let ok = parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 9 && p.chars().all(|c| c.is_ascii_digit()));
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "version \"{v}\" must look like 1.2.3"
        )))
    }
}

/// Compares two `x.y.z` versions.
pub fn version_key(v: &str) -> (u64, u64, u64) {
    let mut it = v.split('.').map(|p| p.parse().unwrap_or(0));
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
    )
}

pub fn parse_schedule(expr: &str) -> Result<croner::Cron> {
    croner::Cron::new(expr).parse().map_err(|e| {
        Error::invalid(format!(
            "schedule \"{expr}\" isn't a valid cron expression: {e}"
        ))
    })
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Manifest> {
        serde_json::from_slice(bytes)
            .map_err(|e| Error::invalid(format!("manifest.json isn't valid: {e}")))
    }

    /// The `ext` namespaces this app may write.
    pub fn namespaces(&self) -> Vec<String> {
        if self.extensions.is_empty() {
            vec![default_namespace(&self.id)]
        } else {
            self.extensions.clone()
        }
    }

    /// Checks the manifest against itself and the bundle's files.
    pub fn validate(&self, files: &Files) -> Result<()> {
        if self.manifest_version != 1 {
            return Err(Error::invalid("manifest_version must be 1"));
        }
        ids::validate(&self.id)?;
        if self.display_name.trim().is_empty() || self.display_name.len() > 80 {
            return Err(Error::invalid("display_name must be 1-80 characters"));
        }
        check_semver(&self.version)?;
        if !self.permissions.is_empty() {
            validate_scopes(&self.permissions)?;
        }
        for ns in &self.extensions {
            let ok = ns.len() <= 40
                && ns.starts_with(|c: char| c.is_ascii_lowercase())
                && ns
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
            if !ok {
                return Err(Error::invalid(format!(
                    "extension \"{ns}\" must be lowercase letters, digits and underscores"
                )));
            }
        }
        for path in files.keys() {
            check_file_path(path)?;
        }
        let need = |path: &str, what: &str| -> Result<()> {
            check_file_path(path)?;
            if files.contains_key(path) {
                Ok(())
            } else {
                Err(Error::invalid(format!(
                    "{what} \"{path}\" isn't in the bundle"
                )))
            }
        };
        if let Some(pages) = &self.pages {
            need(&pages.entry, "pages.entry")?;
        }
        let mut seen = BTreeSet::new();
        for h in &self.handlers {
            ids::validate(&h.id)?;
            if !seen.insert(format!("h:{}", h.id)) {
                return Err(Error::invalid(format!(
                    "two handlers are named \"{}\"",
                    h.id
                )));
            }
            if !h.file.ends_with(".js") {
                return Err(Error::invalid(format!(
                    "handler {} must be a .js file",
                    h.id
                )));
            }
            need(&h.file, "handler file")?;
            if let Some(s) = &h.schedule {
                parse_schedule(s)?;
            }
            for t in &h.triggers {
                schema::collection(&t.collection)?;
                if t.on.is_empty()
                    || t.on
                        .iter()
                        .any(|o| !matches!(o.as_str(), "create" | "update" | "delete"))
                {
                    return Err(Error::invalid(format!(
                        "handler {} triggers need \"on\": create, update and/or delete",
                        h.id
                    )));
                }
                let scope_ok = self.permissions.iter().any(|p| {
                    p.split_once(':')
                        .is_some_and(|(c, _)| c == "*" || c == t.collection)
                });
                if !scope_ok {
                    return Err(Error::invalid(format!(
                        "handler {} triggers on {} but the app has no permission for it",
                        h.id, t.collection
                    )));
                }
            }
        }
        for s in &self.surfaces {
            ids::validate(&s.id)?;
            if !seen.insert(format!("s:{}", s.id)) {
                return Err(Error::invalid(format!(
                    "two surfaces are named \"{}\"",
                    s.id
                )));
            }
            need(&s.page, "surface page")?;
        }
        Ok(())
    }

    /// What the app asks for, in plain words, for the install screen.
    pub fn permission_summary(&self) -> Vec<String> {
        let mut out = Vec::new();
        for p in &self.permissions {
            if let Some((coll, level)) = p.split_once(':') {
                let what = if coll == "*" {
                    "all your data".to_string()
                } else {
                    coll.replace('_', " ")
                };
                out.push(match level {
                    "write" => format!("Read and change {what}"),
                    _ => format!("Read {what}"),
                });
            }
        }
        out.push(format!(
            "Add its own fields to records ({})",
            self.namespaces().join(", ")
        ));
        for h in &self.handlers {
            if let Some(s) = &h.schedule {
                out.push(format!("Run \"{}\" on a schedule ({s})", h.id));
            }
            for t in &h.triggers {
                out.push(format!(
                    "Run \"{}\" when {} are {}",
                    h.id,
                    t.collection,
                    t.on.iter()
                        .map(|o| format!("{o}d"))
                        .collect::<Vec<_>>()
                        .join(" or ")
                ));
            }
        }
        for s in &self.surfaces {
            out.push(format!(
                "Share a page with people you invite: \"{}\"",
                s.display_name
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bundle() -> (Manifest, Files) {
        let manifest: Manifest = serde_json::from_value(json!({
            "manifest_version": 1,
            "id": "photo-digest",
            "display_name": "Photo Digest",
            "version": "1.0.0",
            "permissions": ["photos:read", "blobs:read"],
            "pages": {"entry": "index.html"},
            "handlers": [
                {"id": "send", "file": "send.js", "schedule": "0 9 * * SUN"},
                {"id": "tag", "file": "tag.js", "triggers": [{"collection": "photos", "on": ["create"]}]}
            ],
            "surfaces": [{"id": "weekly", "display_name": "This week's photos", "page": "weekly.html"}]
        }))
        .unwrap();
        let files: Files = ["index.html", "send.js", "tag.js", "weekly.html"]
            .into_iter()
            .map(|p| (p.to_string(), b"x".to_vec()))
            .collect();
        (manifest, files)
    }

    #[test]
    fn accepts_a_good_bundle_and_summarizes_it() {
        let (m, files) = bundle();
        m.validate(&files).unwrap();
        assert_eq!(m.namespaces(), ["photo_digest"]);
        let summary = m.permission_summary();
        assert!(summary.contains(&"Read photos".to_string()));
        assert!(summary
            .iter()
            .any(|s| s.contains("when photos are created")));
        assert!(summary.iter().any(|s| s.contains("This week's photos")));
    }

    #[test]
    fn rejects_problems() {
        let (m, files) = bundle();
        let mut missing = files.clone();
        missing.remove("send.js");
        assert!(m.validate(&missing).is_err());

        let mut bad_path = files.clone();
        bad_path.insert("../etc/passwd".into(), vec![]);
        assert!(m.validate(&bad_path).is_err());

        let mut bad = m.clone();
        bad.version = "1.0".into();
        assert!(bad.validate(&files).is_err());

        let mut bad = m.clone();
        bad.handlers[0].schedule = Some("every sunday".into());
        assert!(bad.validate(&files).is_err());

        let mut bad = m.clone();
        bad.handlers[1].triggers[0].collection = "receipts".into();
        assert!(bad.validate(&files).is_err(), "trigger needs a permission");

        assert!(Manifest::parse(br#"{"manifest_version":1,"surprise":true}"#).is_err());
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(version_key("1.10.0") > version_key("1.9.3"));
    }
}

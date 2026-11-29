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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::auth::validate_scopes;
use crate::{bindings, ids, schema, Error, Result};

fn default_schema_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct AiManifestConfig {
    #[serde(default)]
    pub required: bool,
    /// Logical capability tiers used by this app (subset of `"fast"`, `"smart"`, `"vision"`, `"embed"`).
    #[serde(default)]
    pub tiers: Vec<String>,
    #[serde(default)]
    pub default_local_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl AiManifestConfig {
    pub fn validate(&self) -> Result<()> {
        let mut seen = BTreeSet::new();
        for tier in &self.tiers {
            if !matches!(tier.as_str(), "fast" | "smart" | "vision" | "embed") {
                return Err(Error::invalid(format!(
                    "ai.tiers contains unknown tier \"{tier}\" (must be fast, smart, vision, or embed)"
                )));
            }
            if !seen.insert(tier.as_str()) {
                return Err(Error::invalid(format!(
                    "ai.tiers lists \"{tier}\" more than once"
                )));
            }
        }
        if let Some(reason) = &self.reason {
            if reason.chars().count() > 500 {
                return Err(Error::invalid("ai.reason must be at most 500 characters"));
            }
        }
        Ok(())
    }
}

/// Universal Links (iOS), App Links (Android), custom-scheme handoff, and
/// optional store download links for a native app connected to this Homestead.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeLinksConfig {
    /// Apple App ID (`<TEAMID>.<bundle.id>`, e.g. `"ABCDE12345.com.example.photos"`),
    /// served in `/.well-known/apple-app-site-association`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ios_app_id: Option<String>,
    /// Android package name (e.g. `"com.example.photos"`), served in
    /// `/.well-known/assetlinks.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_package: Option<String>,
    /// Colon-separated uppercase SHA-256 signing certificate fingerprints
    /// (`"AA:BB:...:FF"`) served in `/.well-known/assetlinks.json`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub android_sha256_cert_fingerprints: Vec<String>,
    /// Reverse-domain custom URL scheme (e.g. `"app.familyphotos"`) used by
    /// `/i/{invite}` for browser-to-app handoff (`<scheme>:/invite?url=...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url_scheme: Option<String>,
    /// Optional HTTPS App Store / TestFlight link shown on `/i/{invite}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ios_store_url: Option<String>,
    /// Optional HTTPS Google Play / APK link shown on `/i/{invite}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android_store_url: Option<String>,
}

impl NativeLinksConfig {
    pub fn is_empty(&self) -> bool {
        self.ios_app_id.as_deref().is_none_or(|s| s.trim().is_empty())
            && self
                .android_package
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            && self.android_sha256_cert_fingerprints.is_empty()
            && self
                .url_scheme
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            && self
                .ios_store_url
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            && self
                .android_store_url
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
    }

    /// Validates and returns a normalized copy (trimmed strings, uppercase
    /// colon-separated SHA-256 fingerprints, lowercase `url_scheme`).
    pub fn normalized(&self) -> Result<Self> {
        let trim_opt = |o: &Option<String>| {
            o.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };

        let ios_app_id = trim_opt(&self.ios_app_id);
        if let Some(ref id) = ios_app_id {
            if id.len() > 160 {
                return Err(Error::invalid("native_links.ios_app_id is too long"));
            }
            let Some((team, bundle)) = id.split_once('.') else {
                return Err(Error::invalid(
                    "native_links.ios_app_id must look like TEAMID.com.example.app",
                ));
            };
            let team_ok = (1..=16).contains(&team.len())
                && team
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
            let bundle_ok = bundle.contains('.')
                && bundle.split('.').all(|seg| {
                    !seg.is_empty()
                        && seg
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                });
            if !team_ok || !bundle_ok {
                return Err(Error::invalid(
                    "native_links.ios_app_id must look like TEAMID.com.example.app (uppercase team ID + reverse-DNS bundle ID)",
                ));
            }
        }

        let android_package = trim_opt(&self.android_package);
        if let Some(ref pkg) = android_package {
            if pkg.len() > 160
                || !pkg.contains('.')
                || !pkg.split('.').all(|seg| {
                    !seg.is_empty()
                        && seg.starts_with(|c: char| c.is_ascii_alphabetic())
                        && seg
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
            {
                return Err(Error::invalid(
                    "native_links.android_package must be a valid package name like com.example.app",
                ));
            }
        }

        if self.android_sha256_cert_fingerprints.len() > 8 {
            return Err(Error::invalid(
                "native_links.android_sha256_cert_fingerprints may contain at most 8 fingerprints",
            ));
        }
        let mut normalized_fps = Vec::with_capacity(self.android_sha256_cert_fingerprints.len());
        let mut seen_fps = BTreeSet::new();
        for raw in &self.android_sha256_cert_fingerprints {
            let clean: String = raw
                .trim()
                .chars()
                .filter(|c| *c != ':')
                .collect();
            if clean.len() != 64 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::invalid(
                    "each android_sha256_cert_fingerprints entry must be a 32-byte SHA-256 hex fingerprint (e.g. AA:BB:...)",
                ));
            }
            let upper = clean.to_ascii_uppercase();
            let mut formatted = String::with_capacity(95);
            for (i, chunk) in upper.as_bytes().chunks(2).enumerate() {
                if i > 0 {
                    formatted.push(':');
                }
                formatted.push(chunk[0] as char);
                formatted.push(chunk[1] as char);
            }
            if seen_fps.insert(formatted.clone()) {
                normalized_fps.push(formatted);
            }
        }
        if !normalized_fps.is_empty() && android_package.is_none() {
            return Err(Error::invalid(
                "native_links.android_package is required when android_sha256_cert_fingerprints is set",
            ));
        }

        let url_scheme = trim_opt(&self.url_scheme).map(|s| {
            s.trim_end_matches("://")
                .trim_end_matches(':')
                .to_ascii_lowercase()
        });
        if let Some(ref scheme) = url_scheme {
            let valid = scheme.len() <= 120
                && scheme.contains('.')
                && scheme.starts_with(|c: char| c.is_ascii_lowercase())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ".+-".contains(c));
            if !valid {
                return Err(Error::invalid(
                    "native_links.url_scheme must be a reverse-domain scheme like app.familyphotos or com.example.app",
                ));
            }
        }

        let check_store_url = |field: &str, u: &Option<String>| -> Result<Option<String>> {
            let Some(s) = trim_opt(u) else {
                return Ok(None);
            };
            if !s.starts_with("https://")
                || s.len() <= "https://".len()
                || s.len() > 500
                || s.chars()
                    .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '<' | '>'))
            {
                return Err(Error::invalid(format!(
                    "native_links.{field} must be a valid https:// URL"
                )));
            }
            Ok(Some(s))
        };
        let ios_store_url = check_store_url("ios_store_url", &self.ios_store_url)?;
        let android_store_url = check_store_url("android_store_url", &self.android_store_url)?;

        Ok(NativeLinksConfig {
            ios_app_id,
            android_package,
            android_sha256_cert_fingerprints: normalized_fps,
            url_scheme,
            ios_store_url,
            android_store_url,
        })
    }

    pub fn validate(&self) -> Result<()> {
        self.normalized().map(|_| ())
    }

    /// Infers a reverse-domain `url_scheme` from an app's OAuth `redirect_uris`
    /// (e.g. `app.familyphotos:/oauth` -> `"app.familyphotos"`).
    pub fn infer_scheme_from_redirects(redirect_uris: &[String]) -> Option<String> {
        for uri in redirect_uris {
            if uri.starts_with("http://") || uri.starts_with("https://") {
                continue;
            }
            if let Some((scheme, rest)) = uri.split_once(':') {
                if rest.starts_with('/')
                    && !rest.starts_with("//")
                    && scheme.contains('.')
                    && scheme.starts_with(|c: char| c.is_ascii_lowercase())
                    && scheme.chars().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || ".+-".contains(c)
                    })
                {
                    return Some(scheme.to_string());
                }
            }
        }
        None
    }
}

/// Provenance metadata when an app was remixed from an installed or registry app.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RemixedFrom {
    pub app_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_source: Option<String>,
}

impl RemixedFrom {
    pub fn validate(&self) -> Result<()> {
        ids::validate(&self.app_id)?;
        if let Some(ref v) = self.version {
            if v.trim().is_empty() || v.len() > 64 {
                return Err(Error::invalid("remixed_from.version must be 1-64 characters"));
            }
        }
        if let Some(ref src) = self.registry_source {
            if src.trim().is_empty() || src.len() > 160 {
                return Err(Error::invalid(
                    "remixed_from.registry_source must be 1-160 characters",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub manifest_version: u32,
    pub id: String,
    pub display_name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub collections: Vec<schema::Collection>,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Optional Homestead-brokered AI metadata (`required`, `tiers`, `default_local_only`, `reason`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiManifestConfig>,
    /// Optional declarative access policy (`member_default`, `inheritance`, `roles`, `capabilities`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<crate::access::AccessPolicy>,
    /// Optional native deep-link metadata (Universal Links, App Links, custom scheme, store URLs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_links: Option<NativeLinksConfig>,
    /// Optional provenance when this app was remixed from another app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remixed_from: Option<RemixedFrom>,
    /// The `ext` namespaces it may write. Left out, the app gets one named
    /// after itself; `[]` means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Vec<String>>,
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
pub struct InboxTrigger {
    /// Plain-English description of what incoming items this handler accepts.
    pub description: String,
    /// Optional MIME patterns (e.g. `"application/pdf"`, `"image/*"`, `"text/*"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mime_types: Vec<String>,
    /// Optional short example phrases or filenames to guide AI routing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct IntakeConfig {
    /// Envelope kinds this intake handler accepts (e.g. `"file"`, `"email"`).
    pub accepts: Vec<String>,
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
    /// Whether the app's pages may run it for the signed-in person.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_pages: bool,
    /// Optional declarative participation in the Universal Household Inbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox: Option<InboxTrigger>,
    /// Optional ingestion intake declaration so pipelines can deliver items here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intake: Option<IntakeConfig>,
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

pub(crate) fn check_file_path(path: &str) -> Result<()> {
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

pub(crate) fn check_semver(v: &str) -> Result<()> {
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
        match &self.extensions {
            None => vec![default_namespace(&self.id)],
            Some(e) => e.clone(),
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
        if self.schema_version < 1 {
            return Err(Error::invalid("schema_version must be at least 1"));
        }
        let mut declared = BTreeSet::new();
        for coll in &self.collections {
            schema::validate_collection_spec(coll)?;
            if !declared.insert(coll.name.as_str()) {
                return Err(Error::invalid(format!(
                    "collection \"{}\" is declared more than once",
                    coll.name
                )));
            }
        }
        if !self.permissions.is_empty() {
            validate_scopes(&self.permissions)?;
        }
        if let Some(ai) = &self.ai {
            ai.validate()?;
        }
        if let Some(access) = &self.access {
            access.validate(&self.collections)?;
        }
        if let Some(nl) = &self.native_links {
            nl.validate()?;
        }
        for ns in self.extensions.iter().flatten() {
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
            if let Some(inbox) = &h.inbox {
                let desc = inbox.description.trim();
                if desc.is_empty() || desc.chars().count() > 400 {
                    return Err(Error::invalid(format!(
                        "handler {} inbox.description must be 1-400 characters",
                        h.id
                    )));
                }
                if inbox.mime_types.len() > 16 {
                    return Err(Error::invalid(format!(
                        "handler {} inbox.mime_types may have at most 16 entries",
                        h.id
                    )));
                }
                for mt in &inbox.mime_types {
                    let valid = mt.contains('/')
                        && !mt.trim().is_empty()
                        && mt.len() <= 80
                        && mt
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || "/*-+.".contains(c));
                    if !valid {
                        return Err(Error::invalid(format!(
                            "handler {} inbox.mime_types entry \"{mt}\" is invalid",
                            h.id
                        )));
                    }
                }
                if inbox.examples.len() > 10 {
                    return Err(Error::invalid(format!(
                        "handler {} inbox.examples may have at most 10 entries",
                        h.id
                    )));
                }
                for ex in &inbox.examples {
                    if ex.trim().is_empty() || ex.chars().count() > 160 {
                        return Err(Error::invalid(format!(
                            "handler {} inbox.examples entries must be 1-160 characters",
                            h.id
                        )));
                    }
                }
            }
            for t in &h.triggers {
                if !schema::is_valid_collection_ref(&t.collection) {
                    return Err(Error::invalid(format!(
                        "handler {} trigger collection \"{}\" isn't a valid collection name",
                        h.id, t.collection
                    )));
                }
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
            if let Some(intake) = &h.intake {
                if intake.accepts.is_empty() {
                    return Err(Error::invalid(format!(
                        "handler {} intake.accepts must list at least one kind",
                        h.id
                    )));
                }
                let mut seen_kinds = BTreeSet::new();
                for kind in &intake.accepts {
                    let valid = !kind.is_empty()
                        && kind.len() <= 32
                        && kind.starts_with(|c: char| c.is_ascii_lowercase())
                        && kind
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
                    if !valid {
                        return Err(Error::invalid(format!(
                            "handler {} intake kind \"{kind}\" must be 1-32 lowercase letters, digits, _ or - starting with a letter",
                            h.id
                        )));
                    }
                    if !seen_kinds.insert(kind.as_str()) {
                        return Err(Error::invalid(format!(
                            "handler {} intake.accepts lists \"{kind}\" more than once",
                            h.id
                        )));
                    }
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

    /// Validates that every `reference` target in `self.collections` points to
    /// `"people"`, `"blobs"`, another collection in `self.collections`, or a
    /// collection already registered on the Homestead.
    pub fn validate_references(&self, existing: &HashSet<String>) -> Result<()> {
        let declared: HashSet<&str> = self.collections.iter().map(|c| c.name.as_str()).collect();
        for coll in &self.collections {
            for target in schema::reference_targets(coll) {
                let ok = target == "people"
                    || target == "blobs"
                    || declared.contains(target)
                    || existing.contains(target);
                if !ok {
                    return Err(Error::invalid(format!(
                        "collection \"{}\" references unknown collection \"{target}\"",
                        coll.name
                    )));
                }
            }
        }
        Ok(())
    }

    /// What the app asks for, in plain words, for the install screen.
    pub fn permission_summary(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut changes_records = false;
        for p in &self.permissions {
            let Some((coll, level)) = p.split_once(':') else {
                continue;
            };
            let line = match (coll, level) {
                ("sandboxes", _) => {
                    "Make practice copies of your Homestead with made-up data".to_string()
                }
                ("proposals", "write") => "Suggest changes for an admin to approve".to_string(),
                ("proposals", _) => "See suggested changes".to_string(),
                ("schema", _) => "See what kinds of records your Homestead keeps".to_string(),
                ("ai", "use") => "Use your Homestead's AI model".to_string(),
                ("ai", "vision") => {
                    "Let your Homestead's AI look at files you share with it".to_string()
                }
                ("grants", "manage") => {
                    "Manage who can access this app's shared items".to_string()
                }
                ("groups", "write") => "Create and update family groups".to_string(),
                ("groups", _) => "See family groups".to_string(),
                ("invites", "create_guest") => {
                    "Invite new guests to use this app".to_string()
                }
                ("blobs", "read_referenced") => {
                    "Read files attached to records it can see".to_string()
                }
                ("blobs", "write_referenced") => {
                    "Upload and read files attached to records it can see".to_string()
                }
                _ => {
                    let what = match coll {
                        "*" => "all your household's records".to_string(),
                        "blobs" => "files".to_string(),
                        c => c.replace(['_', '-'], " "),
                    };
                    match level {
                        "write" => {
                            changes_records = true;
                            format!("Read and change {what}")
                        }
                        "extend" => {
                            changes_records = true;
                            format!("Read {what} and add notes of its own to them")
                        }
                        "share" => format!("Share {what} with family and guests"),
                        _ => format!("Read {what}"),
                    }
                }
            };
            out.push(line);
        }
        let ns = self.namespaces();
        if changes_records && !ns.is_empty() {
            out.push(format!(
                "Keep its own fields on records ({})",
                ns.join(", ")
            ));
        }
        for h in &self.handlers {
            if h.from_pages {
                out.push(format!("Let people run \"{}\" from its pages", h.id));
            }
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
            if let Some(intake) = &h.intake {
                out.push(format!(
                    "Receive imported {} items via \"{}\"",
                    intake.accepts.join(" or "),
                    h.id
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

// Installs

use base64::Engine;
use ed25519_dalek::{Signer, SigningKey, Verifier, VerifyingKey};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::store::{ListParams, Store};
use crate::timefmt;

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS app_versions (
    app_id      TEXT NOT NULL,
    version     TEXT NOT NULL,
    manifest    TEXT NOT NULL,
    digest      TEXT NOT NULL,
    signature   TEXT NOT NULL,
    installer   TEXT NOT NULL,
    create_time TEXT NOT NULL,
    PRIMARY KEY (app_id, version)
);
CREATE TABLE IF NOT EXISTS app_files (
    app_id  TEXT NOT NULL,
    version TEXT NOT NULL,
    path    TEXT NOT NULL,
    content BLOB NOT NULL,
    PRIMARY KEY (app_id, version, path)
);
"#;

/// Largest bundle the hub accepts, in bytes of file content.
pub const MAX_BUNDLE_BYTES: usize = 50 * 1024 * 1024;

/// Reads `{"files": {"path": "<base64>"}}` into bundle files.
pub fn decode_files(body: &Value) -> Result<Files> {
    let obj = body
        .get("files")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::invalid("a bundle is {\"files\": {\"path\": \"<base64>\"}}"))?;
    let mut files = Files::new();
    let mut total = 0;
    for (path, content) in obj {
        let text = content
            .as_str()
            .ok_or_else(|| Error::invalid(format!("{path} must be a base64 string")))?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(|_| Error::invalid(format!("{path} isn't valid base64")))?;
        total += bytes.len();
        files.insert(path.clone(), bytes);
    }
    if total > MAX_BUNDLE_BYTES {
        return Err(Error::invalid("bundles can be at most 50 MB"));
    }
    Ok(files)
}

/// The bundle's digest: SHA-256 over each file's path and content hash.
pub fn bundle_digest(files: &Files) -> String {
    let mut outer = Sha256::new();
    for (path, content) in files {
        outer.update(path.as_bytes());
        outer.update([0]);
        outer.update(Sha256::digest(content));
        outer.update(b"\n");
    }
    outer
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// An app's installed version, scopes, and whether it was uninstalled.
type AppRow = (Option<String>, Vec<String>, bool);

/// How a collection declared by an app relates to existing household collections.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CollectionPreview {
    pub name: String,
    pub type_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub fields: Vec<schema::Field>,
    /// `"create"` when no household collection uses this name yet,
    /// `"existing"` when this app is already bound to it, or
    /// `"conflict"` when another household collection already uses this name.
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub existing_collection: Option<String>,
    /// Default target collection name if installed with `CreateDefault`.
    pub default_target: String,
}

/// What the admin sees before approving an install.
/// Summary of bundle file changes when upgrading an already-installed app.
#[derive(Debug, Clone, Serialize, Default)]
pub struct BundleFileDiff {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modified: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstallPreview {
    pub app: String,
    pub display_name: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_version: Option<String>,
    pub schema_version: u32,
    /// Everything the app may do, in plain words.
    pub permissions: Vec<String>,
    /// Scopes this version asks for that the installed one didn't.
    pub new_scopes: Vec<String>,
    /// Collections declared by the app and how they relate to existing ones.
    pub collections: Vec<CollectionPreview>,
    /// Declared collection names that do not exist yet on the Homestead.
    pub new_collections: Vec<String>,
    /// Declared collection names that overlap with an existing household collection.
    pub overlapping_collections: Vec<String>,
    /// Collections newly declared or accessed in this version compared to the installed version.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_collections: Vec<String>,
    /// Classified schema diff when upgrading an already-installed app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_diff: Option<bindings::SchemaDiff>,
    /// Bundle file changes compared to the currently installed version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_diff: Option<BundleFileDiff>,
    /// Optional AI metadata declared by the app manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiManifestConfig>,
    /// Optional remix provenance declared by the app manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remixed_from: Option<RemixedFrom>,
    pub digest: String,
    /// The steward's notes on what the app asks for.
    pub review: Vec<crate::steward::Note>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppVersion {
    pub path: String,
    pub version: String,
    pub digest: String,
    /// Ed25519 signature of the digest by this Homestead's bundle key.
    pub signature: String,
    pub installer: String,
    pub create_time: String,
    pub current: bool,
}

fn manifest_of(files: &Files) -> Result<Manifest> {
    let bytes = files
        .get("manifest.json")
        .ok_or_else(|| Error::invalid("the bundle needs a manifest.json"))?;
    let manifest = Manifest::parse(bytes)?;
    manifest.validate(files)?;
    Ok(manifest)
}

impl Store {
    fn signing_key(&self) -> Result<SigningKey> {
        if let Some(stored) = self.setting("bundle_signing_key")? {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(stored)
                .map_err(|e| Error::Internal(e.to_string()))?;
            let arr: [u8; 32] = bytes
                .try_into()
                .map_err(|_| Error::Internal("bad signing key".into()))?;
            return Ok(SigningKey::from_bytes(&arr));
        }
        let key = SigningKey::generate(&mut rand::rngs::OsRng);
        self.conn().execute(
            "INSERT INTO settings (key, value) VALUES ('bundle_signing_key', ?1)",
            params![b64(key.as_bytes())],
        )?;
        Ok(key)
    }

    /// Signs a canonical bundle digest with this Homestead's Ed25519 key.
    pub(crate) fn sign_bundle_digest(&self, digest: &str) -> Result<String> {
        let key = self.signing_key()?;
        Ok(b64(key.sign(digest.as_bytes()).to_bytes().as_slice()))
    }

    /// The public key browsers use to check app code, as base64.
    pub fn bundle_public_key(&self) -> Result<String> {
        Ok(b64(self.signing_key()?.verifying_key().as_bytes()))
    }

    /// Checks a signature made by this Homestead's bundle key.
    pub fn verify_bundle_signature(&self, digest: &str, signature: &str) -> Result<bool> {
        let key: VerifyingKey = self.signing_key()?.verifying_key();
        let Ok(sig) = base64::engine::general_purpose::STANDARD.decode(signature) else {
            return Ok(false);
        };
        let Ok(sig) = ed25519_dalek::Signature::from_slice(&sig) else {
            return Ok(false);
        };
        Ok(key.verify(digest.as_bytes(), &sig).is_ok())
    }

    fn current_version(&self, app_id: &str) -> Result<Option<AppRow>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT version, scopes, delete_time IS NOT NULL FROM apps WHERE id = ?1",
                params![app_id],
                |r| {
                    let scopes: String = r.get(1)?;
                    Ok((
                        r.get(0)?,
                        serde_json::from_str(&scopes).unwrap_or_default(),
                        r.get(2)?,
                    ))
                },
            )
            .optional()?)
    }

    pub fn preview_install(&self, files: &Files) -> Result<InstallPreview> {
        let manifest = manifest_of(files)?;
        let current = self.current_version(&manifest.id)?;
        let (current_version, old_scopes) = match &current {
            Some((v, scopes, false)) => (v.clone(), scopes.clone()),
            _ => (None, Vec::new()),
        };
        if let Some((None, _, false)) = current {
            return Err(Error::AlreadyExists(format!(
                "apps/{} is a token-only app; pick another id",
                manifest.id
            )));
        }
        if let Some(cv) = &current_version {
            if version_key(&manifest.version) <= version_key(cv) {
                return Err(Error::FailedPrecondition(format!(
                    "apps/{} is at {cv}; a new install needs a higher version",
                    manifest.id
                )));
            }
        }
        // One app's fields are its own: no two apps share a namespace.
        for other in self.apps()? {
            if other.id == manifest.id {
                continue;
            }
            if let Some(ns) = manifest
                .namespaces()
                .iter()
                .find(|ns| other.extensions.contains(ns))
            {
                return Err(Error::AlreadyExists(format!(
                    "ext.{ns} belongs to {}; pick another extension name",
                    other.path
                )));
            }
        }
        let existing_household = self.collections()?;
        let existing_names: HashSet<String> = existing_household
            .iter()
            .map(|c| c.name.clone())
            .collect();
        manifest.validate_references(&existing_names)?;

        let mut simulated_taken = existing_names.clone();
        let mut collections = Vec::with_capacity(manifest.collections.len());
        let mut new_collections = Vec::new();
        let mut overlapping_collections = Vec::new();
        for coll in &manifest.collections {
            let norm = schema::normalize_collection_spec(coll)?;
            if let Some(prev) = self.resolve_binding(&manifest.id, &norm.name, None)? {
                if existing_names.contains(&prev.target_collection) {
                    collections.push(CollectionPreview {
                        name: norm.name,
                        type_name: norm.type_name,
                        description: norm.description,
                        fields: norm.fields,
                        status: "existing".into(),
                        existing_collection: Some(prev.target_collection.clone()),
                        default_target: prev.target_collection,
                    });
                    continue;
                }
            }
            if existing_names.contains(&norm.name) {
                let default_target =
                    bindings::sanitized_prefixed_name(&manifest.id, &norm.name, &simulated_taken);
                simulated_taken.insert(default_target.clone());
                overlapping_collections.push(norm.name.clone());
                collections.push(CollectionPreview {
                    existing_collection: Some(norm.name.clone()),
                    name: norm.name,
                    type_name: norm.type_name,
                    description: norm.description,
                    fields: norm.fields,
                    status: "conflict".into(),
                    default_target,
                });
            } else {
                simulated_taken.insert(norm.name.clone());
                new_collections.push(norm.name.clone());
                collections.push(CollectionPreview {
                    default_target: norm.name.clone(),
                    name: norm.name,
                    type_name: norm.type_name,
                    description: norm.description,
                    fields: norm.fields,
                    status: "create".into(),
                    existing_collection: None,
                });
            }
        }

        let (schema_diff, added_collections) = if current_version.is_some() {
            let old_schema = self.app_schema(&manifest.id, None)?;
            let old_colls = old_schema
                .as_ref()
                .map(|s| s.collections.as_slice())
                .unwrap_or(&[]);
            let diff =
                bindings::classify_schema_diff(old_colls, &manifest.collections, &existing_household);
            let mut old_accessed: BTreeSet<String> = old_colls
                .iter()
                .map(|c| c.name.clone())
                .collect();
            for s in &old_scopes {
                if let Some((coll, _)) = s.split_once(':') {
                    if coll != "*" && coll != "ai" && !crate::auth::SERVICE_SCOPES.contains(&coll) {
                        old_accessed.insert(coll.to_string());
                    }
                }
            }
            let mut new_accessed: BTreeSet<String> = manifest
                .collections
                .iter()
                .map(|c| c.name.clone())
                .collect();
            for s in &manifest.permissions {
                if let Some((coll, _)) = s.split_once(':') {
                    if coll != "*" && coll != "ai" && !crate::auth::SERVICE_SCOPES.contains(&coll) {
                        new_accessed.insert(coll.to_string());
                    }
                }
            }
            let added: Vec<String> = new_accessed
                .difference(&old_accessed)
                .cloned()
                .collect();
            (Some(diff), added)
        } else {
            (None, Vec::new())
        };

        let new_scopes: Vec<String> = manifest
            .permissions
            .iter()
            .filter(|p| !old_scopes.contains(p))
            .cloned()
            .collect();
        let mut review = crate::steward::review_with_store(self, &manifest, files)?;
        if current_version.is_some() {
            if !new_scopes.is_empty() {
                review.push(crate::steward::Note {
                    level: "warning",
                    message: format!(
                        "This update asks for new permissions: {}.",
                        new_scopes.join(", ")
                    ),
                });
            }
            if !added_collections.is_empty() {
                review.push(crate::steward::Note {
                    level: "warning",
                    message: format!(
                        "This update accesses additional collections: {}.",
                        added_collections.join(", ")
                    ),
                });
            }
        }
        let file_diff = if current_version.is_some() {
            self.app_installed_bundle(&manifest.id)
                .ok()
                .map(|old_files| {
                let mut diff = BundleFileDiff::default();
                for (path, new_bytes) in files {
                    match old_files.get(path) {
                        None => diff.added.push(path.clone()),
                        Some(old_bytes) if old_bytes != new_bytes => diff.modified.push(path.clone()),
                        Some(_) => {}
                    }
                }
                for path in old_files.keys() {
                    if !files.contains_key(path) {
                        diff.removed.push(path.clone());
                    }
                }
                diff
            })
        } else {
            None
        };
        Ok(InstallPreview {
            app: format!("apps/{}", manifest.id),
            display_name: manifest.display_name.clone(),
            version: manifest.version.clone(),
            current_version,
            schema_version: manifest.schema_version,
            permissions: manifest.permission_summary(),
            new_scopes,
            collections,
            new_collections,
            overlapping_collections,
            added_collections,
            schema_diff,
            file_diff,
            ai: manifest.ai.clone(),
            remixed_from: manifest.remixed_from.clone(),
            digest: bundle_digest(files),
            review,
        })
    }

    /// Installs or upgrades an app from its bundle using default collection
    /// resolutions. The caller must be an admin who has seen the preview.
    pub fn install_app(&self, files: &Files, installer: &str) -> Result<crate::App> {
        self.install_app_with_resolutions(files, installer, &HashMap::new())
    }

    /// Installs or upgrades an app from its bundle, persisting `app_schemas`
    /// and provisioning declared collections and bindings atomically.
    pub fn install_app_with_resolutions(
        &self,
        files: &Files,
        installer: &str,
        resolutions: &HashMap<String, bindings::CollectionResolution>,
    ) -> Result<crate::App> {
        let preview = self.preview_install(files)?;
        let manifest = manifest_of(files)?;
        let old_schema = self.app_schema(&manifest.id, None)?;
        let digest = bundle_digest(files);
        let signature = b64(&self.signing_key()?.sign(digest.as_bytes()).to_bytes());
        let now = timefmt::now();
        let app_ns = manifest
            .namespaces()
            .into_iter()
            .next()
            .map(|ns| bindings::sanitize_namespace(&ns))
            .unwrap_or_else(|| bindings::sanitize_namespace(&manifest.id));
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO app_versions (app_id, version, manifest, digest, signature, installer, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                manifest.id,
                manifest.version,
                serde_json::to_string(&manifest).expect("json"),
                digest,
                signature,
                installer,
                now
            ],
        )?;
        for (path, content) in files {
            tx.execute(
                "INSERT INTO app_files (app_id, version, path, content) VALUES (?1, ?2, ?3, ?4)",
                params![manifest.id, manifest.version, path, content],
            )?;
        }
        tx.execute(
            "INSERT INTO apps (id, display_name, scopes, extensions, version, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (id) DO UPDATE SET display_name = excluded.display_name,
               scopes = excluded.scopes, extensions = excluded.extensions,
               version = excluded.version, delete_time = NULL",
            params![
                manifest.id,
                manifest.display_name,
                serde_json::to_string(&manifest.permissions).expect("json"),
                serde_json::to_string(&manifest.namespaces()).expect("json"),
                manifest.version,
                now
            ],
        )?;
        let use_additive_evolution = resolutions.is_empty()
            && preview
                .schema_diff
                .as_ref()
                .is_some_and(|d| d.tier == bindings::EvolutionTier::Additive)
            && old_schema
                .as_ref()
                .is_some_and(|s| manifest.schema_version > s.schema_version);
        if use_additive_evolution {
            bindings::apply_additive_schema_evolution_conn(
                &tx,
                &manifest.id,
                old_schema.as_ref(),
                manifest.schema_version,
                &manifest.collections,
                &app_ns,
                installer,
            )?;
        } else {
            bindings::save_app_schema_conn(
                &tx,
                &manifest.id,
                manifest.schema_version,
                &manifest.collections,
            )?;
            bindings::provision_app_collections_conn(
                &tx,
                &manifest.id,
                manifest.schema_version,
                &manifest.collections,
                resolutions,
                installer,
            )?;
        }
        if manifest.ai.is_some()
            || manifest
                .permissions
                .iter()
                .any(|p| p == "ai:use" || p == "ai:vision")
        {
            let default_local_only = manifest.ai.as_ref().is_some_and(|a| a.default_local_only);
            crate::ai::init_app_ai_policy_if_absent_conn(&tx, &manifest.id, default_local_only)?;
        }
        if let Some(access) = &manifest.access {
            Store::save_app_access_policy_conn(&tx, &manifest.id, manifest.schema_version, access)?;
            Store::apply_app_member_default_conn(&tx, &manifest.id, access)?;
        }
        if let Some(nl) = &manifest.native_links {
            let norm = nl.normalized()?;
            if !norm.is_empty() {
                crate::connect::save_app_native_links_conn(&tx, &manifest.id, Some(&norm))?;
            }
        }
        tx.commit()?;
        drop(conn);
        if !self.ephemeral_apps {
            crate::app_disk::provision_workspace(&self.apps_dir())?;
        }
        crate::app_disk::write_bundle_to_dir(&self.app_dir(&manifest.id), files)?;
        self.app(&manifest.id)
    }

    /// The installed manifest of an app, if it has one.
    pub fn manifest(&self, app_id: &str) -> Result<Option<Manifest>> {
        let row: Option<String> = self
            .conn()
            .query_row(
                "SELECT v.manifest FROM apps a JOIN app_versions v
                   ON v.app_id = a.id AND v.version = a.version
                 WHERE a.id = ?1 AND a.delete_time IS NULL",
                params![app_id],
                |r| r.get(0),
            )
            .optional()?;
        row.map(|m| serde_json::from_str(&m).map_err(|e| Error::Internal(e.to_string())))
            .transpose()
    }

    /// Manifests of every installed app.
    pub fn installed_manifests(&self) -> Result<Vec<Manifest>> {
        let ids: Vec<String> = self
            .apps()?
            .into_iter()
            .filter(|a| a.version.is_some())
            .map(|a| a.id)
            .collect();
        let mut out = Vec::new();
        for id in ids {
            if let Some(m) = self.manifest(&id)? {
                out.push(m);
            }
        }
        Ok(out)
    }

    fn installed_app_version(&self, app_id: &str) -> Result<String> {
        self.conn()
            .query_row(
                "SELECT version FROM apps WHERE id = ?1 AND delete_time IS NULL AND version IS NOT NULL",
                params![app_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("apps/{app_id} isn't installed")))
    }

    /// One file of an installed app — served live from disk when the app's
    /// folder exists, falling back to the SQLite snapshot otherwise.
    pub fn app_file(&self, app_id: &str, path: &str) -> Result<Vec<u8>> {
        let _version = self.installed_app_version(app_id)?;
        let app_dir = self.app_dir(app_id);
        if app_dir.is_dir() {
            return crate::app_disk::read_file_from_dir(&app_dir, path)?
                .ok_or_else(|| Error::NotFound(format!("apps/{app_id} has no file {path}")));
        }
        self.conn()
            .query_row(
                "SELECT f.content FROM apps a JOIN app_files f
                   ON f.app_id = a.id AND f.version = a.version
                 WHERE a.id = ?1 AND a.delete_time IS NULL AND f.path = ?2",
                params![app_id, path],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("apps/{app_id} has no file {path}")))
    }

    /// All file paths of an installed app — read live from disk when the app's
    /// folder exists, falling back to SQLite otherwise.
    pub fn app_file_paths(&self, app_id: &str) -> Result<std::collections::BTreeSet<String>> {
        let _version = self.installed_app_version(app_id)?;
        let app_dir = self.app_dir(app_id);
        if app_dir.is_dir() {
            return crate::app_disk::list_file_paths_in_dir(&app_dir);
        }
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT f.path FROM apps a JOIN app_files f
               ON f.app_id = a.id AND f.version = a.version
             WHERE a.id = ?1 AND a.delete_time IS NULL",
        )?;
        let rows = stmt.query_map(params![app_id], |r| r.get::<_, String>(0))?;
        let mut out = std::collections::BTreeSet::new();
        for row in rows {
            out.insert(row?);
        }
        Ok(out)
    }

    pub fn app_versions(&self, app_id: &str) -> Result<Vec<AppVersion>> {
        let current = self.app(app_id)?.version;
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT version, digest, signature, installer, create_time FROM app_versions
             WHERE app_id = ?1 ORDER BY create_time DESC",
        )?;
        let rows = stmt.query_map(params![app_id], |r| {
            let version: String = r.get(0)?;
            Ok(AppVersion {
                path: format!("apps/{app_id}/versions/{}", version.replace('.', "-")),
                current: current.as_deref() == Some(version.as_str()),
                version,
                digest: r.get(1)?,
                signature: r.get(2)?,
                installer: r.get(3)?,
                create_time: r.get(4)?,
            })
        })?;
        let mut versions: Vec<AppVersion> = rows.collect::<std::result::Result<_, _>>()?;
        versions.sort_by_key(|v| std::cmp::Reverse(version_key(&v.version)));
        Ok(versions)
    }

    /// Switches an app back to an earlier installed version.
    pub fn rollback_app(&self, app_id: &str, version: &str) -> Result<crate::App> {
        self.app(app_id)?;
        let manifest: Option<String> = self
            .conn()
            .query_row(
                "SELECT manifest FROM app_versions WHERE app_id = ?1 AND version = ?2",
                params![app_id, version],
                |r| r.get(0),
            )
            .optional()?;
        let manifest: Manifest =
            serde_json::from_str(&manifest.ok_or_else(|| {
                Error::NotFound(format!("apps/{app_id} has no version {version}"))
            })?)
            .map_err(|e| Error::Internal(e.to_string()))?;
        self.conn().execute(
            "UPDATE apps SET version = ?2, scopes = ?3, extensions = ?4, display_name = ?5 WHERE id = ?1",
            params![
                app_id,
                version,
                serde_json::to_string(&manifest.permissions).expect("json"),
                serde_json::to_string(&manifest.namespaces()).expect("json"),
                manifest.display_name
            ],
        )?;
        let version_files = self.app_installed_bundle(app_id)?;
        crate::app_disk::write_bundle_to_dir(&self.app_dir(app_id), &version_files)?;
        self.app(app_id)
    }

    /// Every record holding this app's extension fields, with just those.
    pub fn export_app_data(&self, app_id: &str) -> Result<Value> {
        let app = self.app(app_id)?;
        let mut records = Vec::new();
        for coll in self.collections()? {
            for ns in &app.extensions {
                let mut token = None;
                loop {
                    let page = self.list(
                        &coll.name,
                        &ListParams {
                            filter: Some(format!("ext.{ns} != null")),
                            max_page_size: Some(500),
                            page_token: token.take(),
                            show_deleted: true,
                            ..Default::default()
                        },
                    )?;
                    for r in &page.results {
                        records.push(json!({"path": r.path(), "ext": {ns: r.data["ext"][ns]}}));
                    }
                    match page.next_page_token {
                        Some(t) => token = Some(t),
                        None => break,
                    }
                }
            }
        }
        let state = self.app_state(app_id)?;
        Ok(
            json!({"app": app.path, "version": app.version, "records": records, "state": state["values"]}),
        )
    }

    /// Uninstalls an app: removes it and its tokens, and with `delete_data`
    /// strips its extension fields from every record (logged as changes).
    pub fn uninstall_app(&self, app_id: &str, delete_data: bool, actor: &str) -> Result<usize> {
        let app = self.app(app_id)?;
        let mut stripped = 0;
        if delete_data {
            for coll in self.collections()? {
                for ns in &app.extensions {
                    loop {
                        let page = self.list(
                            &coll.name,
                            &ListParams {
                                filter: Some(format!("ext.{ns} != null")),
                                max_page_size: Some(500),
                                ..Default::default()
                            },
                        )?;
                        if page.results.is_empty() {
                            break;
                        }
                        for r in page.results {
                            self.update(
                                &coll.name,
                                &r.id,
                                json!({"ext": {ns: null}}),
                                None,
                                actor,
                            )?;
                            stripped += 1;
                        }
                    }
                }
            }
        }
        if delete_data {
            self.conn()
                .execute("DELETE FROM app_state WHERE app_id = ?1", [app_id])?;
        }
        self.delete_app(app_id)?;
        let app_dir = self.app_dir(app_id);
        if app_dir.is_dir() {
            let _ = std::fs::remove_dir_all(&app_dir);
        }
        Ok(stripped)
    }
}

#[cfg(test)]
mod install_tests {
    use super::*;

    fn files(version: &str, perms: &[&str]) -> Files {
        let manifest = json!({
            "manifest_version": 1, "id": "chores", "display_name": "Chores",
            "version": version, "permissions": perms, "pages": {"entry": "index.html"}
        });
        Files::from([
            ("manifest.json".into(), manifest.to_string().into_bytes()),
            (
                "index.html".into(),
                format!("<h1>v{version}</h1>").into_bytes(),
            ),
        ])
    }

    #[test]
    fn install_upgrade_rollback_and_signatures() {
        let store = Store::open_in_memory().unwrap();
        let v1 = files("1.0.0", &["events:read"]);
        let preview = store.preview_install(&v1).unwrap();
        assert_eq!(preview.new_scopes, ["events:read"]);
        let app = store.install_app(&v1, "people/alex").unwrap();
        assert_eq!(app.version.as_deref(), Some("1.0.0"));
        assert_eq!(
            store.app_file("chores", "index.html").unwrap(),
            b"<h1>v1.0.0</h1>"
        );

        assert!(
            store.install_app(&v1, "people/alex").is_err(),
            "same version again"
        );
        let v2 = files("1.1.0", &["events:read", "events:write"]);
        assert_eq!(
            store.preview_install(&v2).unwrap().new_scopes,
            ["events:write"]
        );
        store.install_app(&v2, "people/alex").unwrap();
        assert_eq!(store.app("chores").unwrap().scopes.len(), 2);

        let versions = store.app_versions("chores").unwrap();
        assert!(versions[0].current);
        assert!(store
            .verify_bundle_signature(&versions[0].digest, &versions[0].signature)
            .unwrap());
        assert!(!store
            .verify_bundle_signature("tampered", &versions[0].signature)
            .unwrap());

        store.rollback_app("chores", "1.0.0").unwrap();
        assert_eq!(
            store.app_file("chores", "index.html").unwrap(),
            b"<h1>v1.0.0</h1>"
        );
        assert_eq!(store.app("chores").unwrap().scopes, ["events:read"]);
    }

    #[test]
    fn uninstall_can_strip_the_apps_fields() {
        let store = Store::open_in_memory().unwrap();
        schema::test_schemas::register(&store, &["events"]);
        store
            .install_app(&files("1.0.0", &["events:write"]), "people/alex")
            .unwrap();
        store
            .create(
                "events",
                Some("dinner"),
                json!({"title": "Dinner", "start_time": "2026-11-29T01:00:00Z",
                       "ext": {"chores": {"who": "Sam"}, "other": {"keep": true}}}),
                "apps/chores",
            )
            .unwrap();
        let export = store.export_app_data("chores").unwrap();
        assert_eq!(export["records"][0]["ext"]["chores"]["who"], "Sam");
        assert_eq!(
            store.uninstall_app("chores", true, "people/alex").unwrap(),
            1
        );
        let ev = store.get("events", "dinner").unwrap();
        assert!(ev.data["ext"].get("chores").is_none());
        assert_eq!(ev.data["ext"]["other"]["keep"], true);
        assert!(store.app("chores").is_err());
        // Reinstalling works after an uninstall.
        store
            .install_app(&files("1.0.1", &["events:write"]), "people/alex")
            .unwrap();
    }

    #[test]
    fn digest_changes_with_any_file() {
        let a = files("1.0.0", &[]);
        let mut b = a.clone();
        b.insert("index.html".into(), b"changed".to_vec());
        assert_ne!(bundle_digest(&a), bundle_digest(&b));
    }

    #[test]
    fn manifest_collections_validation_and_preview_overlap_reporting() {
        let store = Store::open_in_memory().unwrap();

        // schema_version: 0 rejected.
        let bad_ver = Files::from([
            (
                "manifest.json".into(),
                json!({
                    "manifest_version": 1,
                    "id": "bad-ver",
                    "display_name": "Bad Ver",
                    "version": "1.0.0",
                    "schema_version": 0,
                    "permissions": ["people:read"]
                })
                .to_string()
                .into_bytes(),
            ),
        ]);
        assert!(store.preview_install(&bad_ver).is_err());

        // Duplicate collection names in manifest rejected.
        let dup_colls = Files::from([(
            "manifest.json".into(),
            json!({
                "manifest_version": 1,
                "id": "dup-app",
                "display_name": "Dup",
                "version": "1.0.0",
                "permissions": ["recipes:write"],
                "collections": [
                    {"name": "recipes", "type_name": "recipe", "fields": [{"name": "title", "kind": "string", "required": true}]},
                    {"name": "recipes", "type_name": "recipe", "fields": [{"name": "title", "kind": "string", "required": true}]}
                ]
            })
            .to_string()
            .into_bytes(),
        )]);
        assert!(store.preview_install(&dup_colls).is_err());

        // Dangling reference target rejected in preview_install.
        let bad_ref = Files::from([(
            "manifest.json".into(),
            json!({
                "manifest_version": 1,
                "id": "bad-ref",
                "display_name": "Bad Ref",
                "version": "1.0.0",
                "permissions": ["recipes:write"],
                "collections": [
                    {
                        "name": "recipes",
                        "type_name": "recipe",
                        "fields": [
                            {"name": "title", "kind": "string", "required": true},
                            {"name": "book", "kind": "reference", "collection": "unknown_books"}
                        ]
                    }
                ]
            })
            .to_string()
            .into_bytes(),
        )]);
        assert!(store.preview_install(&bad_ref).is_err());

        // Valid app 1 declaring `recipes` (referencing `people` and `blobs`).
        let app1 = Files::from([
            (
                "manifest.json".into(),
                json!({
                    "manifest_version": 1,
                    "id": "recipe-book",
                    "display_name": "Recipe Book",
                    "version": "1.0.0",
                    "permissions": ["recipes:write", "people:read", "blobs:read"],
                    "collections": [
                        {
                            "name": "recipes",
                            "type_name": "recipe",
                            "fields": [
                                {"name": "title", "kind": "string", "required": true},
                                {"name": "author", "kind": "reference", "collection": "people"},
                                {"name": "photo", "kind": "reference", "collection": "blobs"}
                            ]
                        }
                    ],
                    "handlers": [
                        {"id": "on-recipe", "file": "h.js", "triggers": [{"collection": "recipes", "on": ["create"]}]}
                    ]
                })
                .to_string()
                .into_bytes(),
            ),
            ("h.js".into(), b"export default () => {};".to_vec()),
        ]);

        let p1 = store.preview_install(&app1).unwrap();
        assert_eq!(p1.schema_version, 1);
        assert_eq!(p1.new_collections, ["recipes"]);
        assert!(p1.overlapping_collections.is_empty());
        assert_eq!(p1.collections[0].status, "create");
        assert_eq!(p1.collections[0].default_target, "recipes");

        store.install_app(&app1, "people/alex").unwrap();

        // App 2 declaring `recipes` (overlaps!) and `meal_plans` (new, referencing `recipes`).
        let app2 = Files::from([(
            "manifest.json".into(),
            json!({
                "manifest_version": 1,
                "id": "meal-planner",
                "display_name": "Meal Planner",
                "version": "1.0.0",
                "permissions": ["recipes:write", "meal_plans:write"],
                "collections": [
                    {
                        "name": "recipes",
                        "type_name": "recipe",
                        "fields": [{"name": "title", "kind": "string", "required": true}]
                    },
                    {
                        "name": "meal_plans",
                        "type_name": "meal_plan",
                        "fields": [
                            {"name": "day", "kind": "string", "required": true},
                            {"name": "recipe", "kind": "reference", "collection": "recipes"}
                        ]
                    }
                ]
            })
            .to_string()
            .into_bytes(),
        )]);

        let p2 = store.preview_install(&app2).unwrap();
        assert_eq!(p2.new_collections, ["meal_plans"]);
        assert_eq!(p2.overlapping_collections, ["recipes"]);
        assert_eq!(p2.collections[0].status, "conflict");
        assert_eq!(
            p2.collections[0].existing_collection.as_deref(),
            Some("recipes")
        );
        assert_eq!(p2.collections[0].default_target, "meal_planner_recipes");
        assert_eq!(p2.collections[1].status, "create");

        // Invalid resolution rolls back the entire install atomically.
        let bad_res = HashMap::from([(
            "recipes".into(),
            bindings::CollectionResolution::BindExisting {
                target_collection: "recipes".into(),
                filter: Some("bad ==".into()),
                defaults: Default::default(),
                field_map: Default::default(),
            },
        )]);
        assert!(store
            .install_app_with_resolutions(&app2, "people/alex", &bad_res)
            .is_err());
        assert!(store.app("meal-planner").is_err());
        assert!(store.collection("meal_plans").is_err());
        assert!(store.app_schema("meal-planner", None).unwrap().is_none());
    }
}

// Runs

pub(crate) const RUNS_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS app_runs (
    id          TEXT PRIMARY KEY,
    app_id      TEXT NOT NULL,
    handler     TEXT NOT NULL,
    event_type  TEXT NOT NULL,
    status      TEXT NOT NULL,
    start_time  TEXT NOT NULL,
    end_time    TEXT NOT NULL,
    logs        TEXT NOT NULL,
    result      TEXT,
    error       TEXT
);
CREATE INDEX IF NOT EXISTS app_runs_by_app ON app_runs (app_id, start_time);
CREATE TABLE IF NOT EXISTS app_state (
    app_id      TEXT PRIMARY KEY,
    data        TEXT NOT NULL,
    update_time TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS app_schedules (
    app_id          TEXT NOT NULL,
    handler         TEXT NOT NULL,
    last_check_time TEXT NOT NULL,
    PRIMARY KEY (app_id, handler)
);
"#;

/// One run of a handler, kept for the app's run history.
#[derive(Debug, Clone, Serialize)]
pub struct Run {
    pub path: String,
    pub id: String,
    pub handler: String,
    pub event_type: String,
    /// `succeeded` or `failed`.
    pub status: String,
    pub start_time: String,
    pub end_time: String,
    pub logs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Store {
    #[allow(clippy::too_many_arguments)]
    pub fn record_run(
        &self,
        app_id: &str,
        handler: &str,
        event_type: &str,
        start_time: &str,
        logs: &[String],
        result: std::result::Result<Option<Value>, String>,
    ) -> Result<Run> {
        let id = ids::generate("rn");
        let end_time = timefmt::now();
        let (status, result, error) = match result {
            Ok(v) => ("succeeded", v, None),
            Err(e) => ("failed", None, Some(e)),
        };
        let conn = self.conn();
        conn.execute(
            "INSERT INTO app_runs (id, app_id, handler, event_type, status, start_time, end_time, logs, result, error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                id,
                app_id,
                handler,
                event_type,
                status,
                start_time,
                end_time,
                serde_json::to_string(logs).expect("json"),
                result.as_ref().map(Value::to_string),
                error
            ],
        )?;
        // Keep the latest 200 runs per app.
        conn.execute(
            "DELETE FROM app_runs WHERE app_id = ?1 AND id NOT IN
               (SELECT id FROM app_runs WHERE app_id = ?1 ORDER BY start_time DESC, rowid DESC LIMIT 200)",
            params![app_id],
        )?;
        Ok(Run {
            path: format!("apps/{app_id}/runs/{id}"),
            id,
            handler: handler.into(),
            event_type: event_type.into(),
            status: status.into(),
            start_time: start_time.into(),
            end_time,
            logs: logs.to_vec(),
            result,
            error,
        })
    }

    pub fn runs(&self, app_id: &str, limit: i64) -> Result<Vec<Run>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, handler, event_type, status, start_time, end_time, logs, result, error
             FROM app_runs WHERE app_id = ?1 ORDER BY start_time DESC, rowid DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![app_id, limit.clamp(1, 200)], |r| {
            let id: String = r.get(0)?;
            let logs: String = r.get(6)?;
            let result: Option<String> = r.get(7)?;
            Ok(Run {
                path: format!("apps/{app_id}/runs/{id}"),
                id,
                handler: r.get(1)?,
                event_type: r.get(2)?,
                status: r.get(3)?,
                start_time: r.get(4)?,
                end_time: r.get(5)?,
                logs: serde_json::from_str(&logs).unwrap_or_default(),
                result: result.and_then(|s| serde_json::from_str(&s).ok()),
                error: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// When the scheduler last looked at a handler. Starts at now.
    pub fn schedule_checked(&self, app_id: &str, handler: &str) -> Result<String> {
        let conn = self.conn();
        let t: Option<String> = conn
            .query_row(
                "SELECT last_check_time FROM app_schedules WHERE app_id = ?1 AND handler = ?2",
                params![app_id, handler],
                |r| r.get(0),
            )
            .optional()?;
        match t {
            Some(t) => Ok(t),
            None => {
                let now = timefmt::now();
                conn.execute(
                    "INSERT INTO app_schedules (app_id, handler, last_check_time) VALUES (?1, ?2, ?3)",
                    params![app_id, handler, now],
                )?;
                Ok(now)
            }
        }
    }

    pub fn set_schedule_checked(&self, app_id: &str, handler: &str, time: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO app_schedules (app_id, handler, last_check_time) VALUES (?1, ?2, ?3)
             ON CONFLICT (app_id, handler) DO UPDATE SET last_check_time = excluded.last_check_time",
            params![app_id, handler, time],
        )?;
        Ok(())
    }
}

impl Store {
    /// Every file of an app's last installed/signed snapshot in SQLite.
    pub fn app_installed_bundle(&self, app_id: &str) -> Result<Files> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT f.path, f.content FROM apps a JOIN app_files f
               ON f.app_id = a.id AND f.version = a.version
             WHERE a.id = ?1 AND a.delete_time IS NULL",
        )?;
        let rows = stmt.query_map(params![app_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let files: Files = rows.collect::<std::result::Result<_, _>>()?;
        if files.is_empty() {
            return Err(Error::NotFound(format!("apps/{app_id} isn't installed")));
        }
        Ok(files)
    }

    /// Every file of an installed app — read live from disk when the app's
    /// folder exists, falling back to SQLite otherwise.
    pub fn app_bundle(&self, app_id: &str) -> Result<Files> {
        let _version = self.installed_app_version(app_id)?;
        let app_dir = self.app_dir(app_id);
        if app_dir.is_dir() {
            let files = crate::app_disk::read_bundle_from_dir(&app_dir)?;
            if !files.is_empty() {
                return Ok(files);
            }
        }
        self.app_installed_bundle(app_id)
    }

    /// Compares an installed app's live folder on disk against its last
    /// installed/signed snapshot in SQLite.
    pub fn app_disk_status(&self, app_id: &str) -> Result<crate::app_disk::AppDiskStatus> {
        let _version = self.installed_app_version(app_id)?;
        let app_dir = self.app_dir(app_id);
        let disk_path = app_dir.to_string_lossy().into_owned();
        if !app_dir.is_dir() {
            return Ok(crate::app_disk::AppDiskStatus {
                disk_path,
                exists_on_disk: false,
                modified_on_disk: false,
                manifest_changed: false,
                manifest_error: None,
                disk_version: None,
                added_files: Vec::new(),
                modified_files: Vec::new(),
                removed_files: Vec::new(),
            });
        }
        let installed = self.app_installed_bundle(app_id)?;
        let live = crate::app_disk::read_bundle_from_dir(&app_dir)?;
        let mut added_files = Vec::new();
        let mut modified_files = Vec::new();
        let mut removed_files = Vec::new();
        for (path, bytes) in &live {
            match installed.get(path) {
                None => added_files.push(path.clone()),
                Some(old) if old != bytes => modified_files.push(path.clone()),
                Some(_) => {}
            }
        }
        for path in installed.keys() {
            if !live.contains_key(path) {
                removed_files.push(path.clone());
            }
        }
        let modified_on_disk =
            !added_files.is_empty() || !modified_files.is_empty() || !removed_files.is_empty();
        let manifest_changed = live.get("manifest.json") != installed.get("manifest.json");
        let (disk_version, manifest_error) = match live.get("manifest.json") {
            None => (None, Some("manifest.json is missing on disk".into())),
            Some(bytes) => match Manifest::parse(bytes) {
                Err(e) => (None, Some(e.to_string())),
                Ok(m) => {
                    let ver = Some(m.version.clone());
                    if m.id != app_id {
                        (
                            ver,
                            Some(format!(
                                "manifest.json id \"{}\" doesn't match app \"{app_id}\"",
                                m.id
                            )),
                        )
                    } else if let Err(e) = m.validate(&live) {
                        (ver, Some(e.to_string()))
                    } else {
                        (ver, None)
                    }
                }
            },
        };
        Ok(crate::app_disk::AppDiskStatus {
            disk_path,
            exists_on_disk: true,
            modified_on_disk,
            manifest_changed,
            manifest_error,
            disk_version,
            added_files,
            modified_files,
            removed_files,
        })
    }

    fn bundle_from_disk_for_sync(&self, app_id: &str) -> Result<Files> {
        let current_version = self.installed_app_version(app_id)?;
        let app_dir = self.app_dir(app_id);
        if !app_dir.is_dir() {
            return Err(Error::NotFound(format!(
                "apps/{app_id} has no folder on disk at {}",
                app_dir.display()
            )));
        }
        let mut files = crate::app_disk::read_bundle_from_dir(&app_dir)?;
        let raw_manifest = files
            .get("manifest.json")
            .ok_or_else(|| Error::invalid("manifest.json is missing on disk"))?;
        let parsed = Manifest::parse(raw_manifest)?;
        if parsed.id != app_id {
            return Err(Error::invalid(format!(
                "manifest.json id \"{}\" doesn't match app \"{app_id}\"",
                parsed.id
            )));
        }
        if version_key(&parsed.version) <= version_key(&current_version) {
            let next_version = crate::app_disk::bump_patch_version(&current_version)
                .ok_or_else(|| {
                    Error::invalid(format!(
                        "raise version above {current_version} in manifest.json"
                    ))
                })?;
            let mut val: Value = serde_json::from_slice(raw_manifest)
                .map_err(|e| Error::invalid(format!("manifest.json isn't valid: {e}")))?;
            val["version"] = Value::String(next_version);
            files.insert(
                "manifest.json".into(),
                serde_json::to_vec_pretty(&val).expect("json"),
            );
        }
        Ok(files)
    }

    /// Previews syncing an app's live folder on disk into a new signed version
    /// (showing permission/schema/file diffs and steward review notes).
    pub fn preview_sync_from_disk(&self, app_id: &str) -> Result<InstallPreview> {
        let files = self.bundle_from_disk_for_sync(app_id)?;
        self.preview_install(&files)
    }

    /// Snapshots and installs an app's live folder on disk as a new signed
    /// version, applying any approved `manifest.json` permission/schema updates.
    pub fn sync_from_disk(
        &self,
        app_id: &str,
        installer: &str,
        resolutions: &HashMap<String, bindings::CollectionResolution>,
    ) -> Result<crate::App> {
        let files = self.bundle_from_disk_for_sync(app_id)?;
        self.install_app_with_resolutions(&files, installer, resolutions)
    }
}

/// The most an app's state may hold.
pub const MAX_STATE_BYTES: usize = 256 * 1024;

impl Store {
    fn app_exists_for_state(&self, app_id: &str) -> Result<bool> {
        if self.app(app_id).is_ok() {
            return Ok(true);
        }
        Ok(self
            .app_approval(app_id)?
            .is_some_and(|a| a.state == "approved"))
    }

    /// An app's own state, `apps/{id}/state`: a small JSON object for
    /// settings and bookkeeping that isn't a household record.
    pub fn app_state(&self, app_id: &str) -> Result<Value> {
        if !self.app_exists_for_state(app_id)? {
            return Err(Error::NotFound(format!("apps/{app_id} not found")));
        }
        let row: Option<(String, String)> = self
            .conn()
            .query_row(
                "SELECT data, update_time FROM app_state WHERE app_id = ?1",
                [app_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (values, update_time) = match row {
            Some((d, t)) => (
                serde_json::from_str(&d).unwrap_or_else(|_| json!({})),
                Some(t),
            ),
            None => (json!({}), None),
        };
        let mut out = json!({"path": format!("apps/{app_id}/state"), "values": values});
        if let Some(t) = update_time {
            out["update_time"] = t.into();
        }
        Ok(out)
    }

    /// Applies a JSON Merge Patch to an app's state values.
    pub fn patch_app_state(&self, app_id: &str, patch: &Value) -> Result<Value> {
        if !patch.is_object() {
            return Err(Error::invalid("state changes must be a JSON object"));
        }
        let mut values = self.app_state(app_id)?["values"].take();
        crate::merge::apply(&mut values, patch);
        let data = values.to_string();
        if data.len() > MAX_STATE_BYTES {
            return Err(Error::ResourceExhausted(format!(
                "an app's state can hold up to {} KB",
                MAX_STATE_BYTES / 1024
            )));
        }
        self.conn().execute(
            "INSERT INTO app_state (app_id, data, update_time) VALUES (?1, ?2, ?3)
             ON CONFLICT (app_id) DO UPDATE SET data = excluded.data, update_time = excluded.update_time",
            rusqlite::params![app_id, data, timefmt::now()],
        )?;
        self.app_state(app_id)
    }
}

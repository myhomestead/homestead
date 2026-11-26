//! GitHub App Registry schema, validation, version comparison, advisory matching,
//! and built-in offline catalog derived from embedded examples.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::app::{Files, Manifest};
use crate::examples::EXAMPLES;
use crate::{ids, steward, Error, Result};

/// Default GitHub repository hosting the official Homestead App Registry.
pub const DEFAULT_REGISTRY_REPO: &str = "rambleraptor/homestead2";

/// Source location for a bundled web app (`kind: "bundle"`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BundleSource {
    /// GitHub repository in `owner/repo` format.
    pub github: String,
    /// Full 40-character lowercase hex Git commit SHA (required for external repos).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Safe relative path within the repository (e.g. `"."` or `"examples/grocery-list"`).
    pub path: String,
}

/// Download/homepage links for a native mobile app (`kind: "native"`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct NativeLinks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ios: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
}

/// One app listed in `registry/apps/<id>.json` and `registry/index.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RegistryEntry {
    pub id: String,
    /// `"bundle"` (web app running inside your Homestead) or `"native"` (phone app).
    pub kind: String,
    pub display_name: String,
    pub summary: String,
    pub author: String,
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<BundleSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collections: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emits: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<NativeLinks>,
}

fn default_severity() -> String {
    "warning".to_string()
}

/// A security or bug notice in `registry/advisories.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Advisory {
    pub app_id: String,
    /// Affected versions or version expressions (e.g. `["1.0.0", "<1.2.0", "*"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub versions: Vec<String>,
    /// Optional single version or version expression (supported alongside `versions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default = "default_severity")]
    pub severity: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Contents of `registry/advisories.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct AdvisoriesFile {
    #[serde(default)]
    pub advisories: Vec<Advisory>,
}

/// Contents of `registry/index.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct RegistryIndex {
    #[serde(default)]
    pub apps: Vec<RegistryEntry>,
    #[serde(default)]
    pub advisories: Vec<Advisory>,
}

/// Validates a GitHub `owner/repo` string.
pub fn validate_github_repo(repo: &str) -> Result<()> {
    let trimmed = repo.trim();
    if trimmed != repo || trimmed.is_empty() {
        return Err(Error::invalid(format!(
            "invalid GitHub repository \"{repo}\"; expected owner/repo"
        )));
    }
    let Some((owner, name)) = repo.split_once('/') else {
        return Err(Error::invalid(format!(
            "invalid GitHub repository \"{repo}\"; expected owner/repo"
        )));
    };
    if name.contains('/') {
        return Err(Error::invalid(format!(
            "invalid GitHub repository \"{repo}\"; expected owner/repo"
        )));
    }
    if owner.is_empty()
        || owner.len() > 39
        || owner.starts_with('-')
        || owner.ends_with('-')
        || !owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(Error::invalid(format!(
            "invalid GitHub owner in \"{repo}\""
        )));
    }
    if name.is_empty()
        || name.len() > 100
        || name == "."
        || name == ".."
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(Error::invalid(format!(
            "invalid GitHub repository name in \"{repo}\""
        )));
    }
    Ok(())
}

/// Validates a full 40-character lowercase hexadecimal Git commit SHA.
pub fn validate_commit_sha(sha: &str) -> Result<()> {
    if sha.len() != 40
        || !sha
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(Error::invalid(format!(
            "commit \"{sha}\" must be a 40-character lowercase hex Git SHA"
        )));
    }
    Ok(())
}

/// Validates a 64-character lowercase hexadecimal SHA-256 digest.
pub fn validate_sha256(digest: &str) -> Result<()> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(Error::invalid(format!(
            "bundle_sha256 \"{digest}\" must be a 64-character lowercase hex SHA-256 digest"
        )));
    }
    Ok(())
}

/// Validates a safe relative path inside a repository (`"."` or relative segments).
pub fn validate_rel_path(path: &str) -> Result<()> {
    if path == "." {
        return Ok(());
    }
    if path.is_empty()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains('\\')
        || path.contains(':')
        || path.contains('\0')
    {
        return Err(Error::invalid(format!(
            "source.path \"{path}\" must be \".\" or a safe relative path"
        )));
    }
    for seg in path.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(Error::invalid(format!(
                "source.path \"{path}\" contains an invalid path segment"
            )));
        }
    }
    Ok(())
}

fn validate_https_url(field: &str, url: &str) -> Result<()> {
    if !url.starts_with("https://") || url.len() <= "https://".len() || url.contains(char::is_whitespace)
    {
        return Err(Error::invalid(format!(
            "{field} \"{url}\" must be an https:// URL"
        )));
    }
    Ok(())
}

/// Validates the schema and supply-chain pinning rules of a [`RegistryEntry`].
pub fn validate_entry(entry: &RegistryEntry) -> Result<()> {
    ids::validate(&entry.id)?;
    if entry.display_name.trim().is_empty() {
        return Err(Error::invalid(format!(
            "registry entry \"{}\" needs a display_name",
            entry.id
        )));
    }
    if entry.summary.trim().is_empty() {
        return Err(Error::invalid(format!(
            "registry entry \"{}\" needs a summary",
            entry.id
        )));
    }
    if entry.author.trim().is_empty() {
        return Err(Error::invalid(format!(
            "registry entry \"{}\" needs an author",
            entry.id
        )));
    }
    if entry.category.trim().is_empty() {
        return Err(Error::invalid(format!(
            "registry entry \"{}\" needs a category",
            entry.id
        )));
    }
    if let Some(ref homepage) = entry.homepage {
        validate_https_url("homepage", homepage)?;
    }

    match entry.kind.as_str() {
        "bundle" => {
            let version = entry
                .version
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    Error::invalid(format!("bundle entry \"{}\" needs a version", entry.id))
                })?;
            let _ = version;

            let source = entry.source.as_ref().ok_or_else(|| {
                Error::invalid(format!("bundle entry \"{}\" needs a source", entry.id))
            })?;
            validate_github_repo(&source.github)?;
            validate_rel_path(&source.path)?;
            if source.github != DEFAULT_REGISTRY_REPO {
                let commit = source.commit.as_deref().ok_or_else(|| {
                    Error::invalid(format!(
                        "external bundle \"{}\" must pin a 40-character commit SHA",
                        entry.id
                    ))
                })?;
                validate_commit_sha(commit)?;
            } else if let Some(ref commit) = source.commit {
                validate_commit_sha(commit)?;
            }

            let sha = entry.bundle_sha256.as_deref().ok_or_else(|| {
                Error::invalid(format!(
                    "bundle entry \"{}\" needs bundle_sha256",
                    entry.id
                ))
            })?;
            validate_sha256(sha)?;
            steward::validate_registry_permissions(&entry.permissions)?;
        }
        "native" => {
            if entry.source.is_some() || entry.bundle_sha256.is_some() {
                return Err(Error::invalid(format!(
                    "native entry \"{}\" must not define source or bundle_sha256",
                    entry.id
                )));
            }
            let links = entry.links.as_ref().ok_or_else(|| {
                Error::invalid(format!("native entry \"{}\" needs links", entry.id))
            })?;
            let mut count = 0usize;
            if let Some(ref u) = links.ios {
                validate_https_url("links.ios", u)?;
                count += 1;
            }
            if let Some(ref u) = links.android {
                validate_https_url("links.android", u)?;
                count += 1;
            }
            if let Some(ref u) = links.homepage {
                validate_https_url("links.homepage", u)?;
                count += 1;
            }
            if count == 0 {
                return Err(Error::invalid(format!(
                    "native entry \"{}\" must include at least one link (ios, android, or homepage)",
                    entry.id
                )));
            }
        }
        "source" => {
            let _version = entry
                .version
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    Error::invalid(format!("source entry \"{}\" needs a version", entry.id))
                })?;
            let source = entry.source.as_ref().ok_or_else(|| {
                Error::invalid(format!("source entry \"{}\" needs a source", entry.id))
            })?;
            validate_github_repo(&source.github)?;
            validate_rel_path(&source.path)?;
            if source.github != DEFAULT_REGISTRY_REPO {
                let commit = source.commit.as_deref().ok_or_else(|| {
                    Error::invalid(format!(
                        "external source \"{}\" must pin a 40-character commit SHA",
                        entry.id
                    ))
                })?;
                validate_commit_sha(commit)?;
            } else if let Some(ref commit) = source.commit {
                validate_commit_sha(commit)?;
            }
            let sha = entry.bundle_sha256.as_deref().ok_or_else(|| {
                Error::invalid(format!(
                    "source entry \"{}\" needs bundle_sha256",
                    entry.id
                ))
            })?;
            validate_sha256(sha)?;
        }
        other => {
            return Err(Error::invalid(format!(
                "registry entry \"{}\" has unknown kind \"{other}\"; expected \"bundle\", \"source\", or \"native\"",
                entry.id
            )));
        }
    }
    Ok(())
}

/// Validates every entry in `registry/advisories.json`.
pub fn validate_advisories(file: &AdvisoriesFile) -> Result<()> {
    for adv in &file.advisories {
        ids::validate(&adv.app_id)?;
        if adv.summary.trim().is_empty() {
            return Err(Error::invalid(format!(
                "advisory for \"{}\" needs a summary",
                adv.app_id
            )));
        }
        if !matches!(
            adv.severity.as_str(),
            "info" | "warning" | "high" | "critical"
        ) {
            return Err(Error::invalid(format!(
                "advisory for \"{}\" has invalid severity \"{}\"",
                adv.app_id, adv.severity
            )));
        }
        if let Some(ref url) = adv.url {
            validate_https_url("advisory.url", url)?;
        }
    }
    Ok(())
}

/// Verifies a bundle's files, manifest, registry policy, SHA-256 digest, and
/// metadata consistency against a [`RegistryEntry`].
pub fn validate_bundle_against_entry(
    entry: &RegistryEntry,
    files: &Files,
) -> Result<(Manifest, Vec<steward::Note>)> {
    if entry.kind != "bundle" {
        return Err(Error::invalid(format!(
            "entry \"{}\" is not a bundled web app",
            entry.id
        )));
    }
    let expected_sha = entry.bundle_sha256.as_deref().ok_or_else(|| {
        Error::invalid(format!("entry \"{}\" is missing bundle_sha256", entry.id))
    })?;
    let actual_sha = steward::bundle_sha256(files);
    if actual_sha != expected_sha {
        return Err(Error::invalid(format!(
            "bundle_sha256 mismatch for \"{}\": expected {expected_sha}, got {actual_sha}",
            entry.id
        )));
    }

    let manifest_bytes = files.get("manifest.json").ok_or_else(|| {
        Error::invalid(format!(
            "bundle for \"{}\" is missing manifest.json",
            entry.id
        ))
    })?;
    let manifest = Manifest::parse(manifest_bytes)?;
    manifest.validate(files)?;
    steward::validate_registry_policy(&manifest)?;

    if manifest.id != entry.id {
        return Err(Error::invalid(format!(
            "manifest.id \"{}\" does not match registry entry id \"{}\"",
            manifest.id, entry.id
        )));
    }
    if entry.version.as_deref() != Some(manifest.version.as_str()) {
        return Err(Error::invalid(format!(
            "entry version {:?} does not match manifest.version \"{}\"",
            entry.version, manifest.version
        )));
    }
    if entry.permissions != manifest.permissions {
        return Err(Error::invalid(format!(
            "entry permissions {:?} do not match manifest permissions {:?}",
            entry.permissions, manifest.permissions
        )));
    }
    let manifest_collections: Vec<String> =
        manifest.collections.iter().map(|c| c.name.clone()).collect();
    if entry.collections != manifest_collections {
        return Err(Error::invalid(format!(
            "entry collections {:?} do not match manifest collections {:?}",
            entry.collections, manifest_collections
        )));
    }

    let notes = steward::review(&manifest, files);
    Ok((manifest, notes))
}

/// Builds deterministic pretty-printed JSON for `registry/index.json`.
pub fn build_index_json(
    mut apps: Vec<RegistryEntry>,
    advisories: Vec<Advisory>,
) -> Result<String> {
    apps.sort_by(|a, b| a.id.cmp(&b.id));
    let mut seen = BTreeSet::new();
    for app in &apps {
        if !seen.insert(app.id.clone()) {
            return Err(Error::invalid(format!(
                "duplicate registry app id \"{}\"",
                app.id
            )));
        }
    }
    let index = RegistryIndex { apps, advisories };
    let mut json = serde_json::to_string_pretty(&index)
        .map_err(|e| Error::Internal(format!("serialize registry index: {e}")))?;
    json.push('\n');
    Ok(json)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedVersion {
    core: Vec<u64>,
    pre: Option<Vec<String>>,
}

fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let s = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    if s.is_empty() {
        return None;
    }
    // Strip build metadata (+...)
    let without_build = s.split('+').next().unwrap_or(s);
    let (core_str, pre_str) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    let mut core = Vec::new();
    for part in core_str.split('.') {
        core.push(part.parse::<u64>().ok()?);
    }
    if core.is_empty() {
        return None;
    }
    let pre = pre_str.map(|p| p.split('.').map(str::to_string).collect());
    Some(ParsedVersion { core, pre })
}

fn compare_pre_identifiers(a: &[String], b: &[String]) -> Ordering {
    for (x, y) in a.iter().zip(b.iter()) {
        let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(nx), Ok(ny)) => nx.cmp(&ny),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => x.cmp(y),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

/// Compares two version strings following SemVer 2.0.0 ordering, with a clean
/// lexicographic fallback for non-numeric versions.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    if a.trim() == b.trim() {
        return Ordering::Equal;
    }
    match (parse_version(a), parse_version(b)) {
        (Some(va), Some(vb)) => {
            let max_len = va.core.len().max(vb.core.len());
            for i in 0..max_len {
                let na = *va.core.get(i).unwrap_or(&0);
                let nb = *vb.core.get(i).unwrap_or(&0);
                let ord = na.cmp(&nb);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            match (&va.pre, &vb.pre) {
                (None, None) => Ordering::Equal,
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (Some(pa), Some(pb)) => compare_pre_identifiers(pa, pb),
            }
        }
        _ => a.trim().cmp(b.trim()),
    }
}

/// Returns true when `available` is strictly newer than `installed`.
pub fn is_newer_version(installed: &str, available: &str) -> bool {
    compare_versions(available, installed) == Ordering::Greater
}

fn matches_version_expr(expr: &str, version: &str) -> bool {
    let e = expr.trim();
    let v = version.trim();
    if e.is_empty() || e == "*" || e.eq_ignore_ascii_case("all") {
        return true;
    }
    if let Some(rest) = e.strip_prefix("<=") {
        return compare_versions(v, rest.trim()) != Ordering::Greater;
    }
    if let Some(rest) = e.strip_prefix(">=") {
        return compare_versions(v, rest.trim()) != Ordering::Less;
    }
    if let Some(rest) = e.strip_prefix('<') {
        return compare_versions(v, rest.trim()) == Ordering::Less;
    }
    if let Some(rest) = e.strip_prefix('>') {
        return compare_versions(v, rest.trim()) == Ordering::Greater;
    }
    if let Some(rest) = e.strip_prefix('=') {
        return compare_versions(v, rest.trim()) == Ordering::Equal;
    }
    compare_versions(v, e) == Ordering::Equal
}

/// Returns true if `advisory` applies to `version`.
pub fn advisory_matches_version(advisory: &Advisory, version: &str) -> bool {
    let mut patterns: Vec<&str> = advisory.versions.iter().map(String::as_str).collect();
    if let Some(ref single) = advisory.version {
        patterns.push(single.as_str());
    }
    if patterns.is_empty() {
        return true;
    }
    patterns.iter().any(|pat| matches_version_expr(pat, version))
}

/// Finds the first advisory applying to `(app_id, version)`.
pub fn matching_advisory<'a>(
    advisories: &'a [Advisory],
    app_id: &str,
    version: Option<&str>,
) -> Option<&'a Advisory> {
    advisories.iter().find(|adv| {
        if adv.app_id != app_id {
            return false;
        }
        match version {
            Some(v) => advisory_matches_version(adv, v),
            None => {
                adv.versions.is_empty() && adv.version.is_none()
                    || adv
                        .versions
                        .iter()
                        .chain(adv.version.iter())
                        .any(|p| p.trim() == "*" || p.trim().eq_ignore_ascii_case("all"))
            }
        }
    })
}

/// Returns the embedded bundle files for a built-in example ID, if it exists.
pub fn builtin_example_files(example_id: &str) -> Option<Files> {
    let mut files = Files::new();
    for &(app_id, path, content) in EXAMPLES {
        if app_id == example_id {
            files.insert(path.to_string(), content.as_bytes().to_vec());
        }
    }
    if files.is_empty() {
        None
    } else {
        Some(files)
    }
}

fn builtin_metadata(app_id: &str) -> (&'static str, &'static [&'static str]) {
    match app_id {
        "documents" => ("documents", &["documents", "pdfs", "scans", "taxes"]),
        "grocery-list" => ("kitchen", &["groceries", "shopping", "kitchen"]),
        "people" => ("household", &["people", "contacts", "households", "addresses"]),
        "receipt-tagger" => ("finance", &["receipts", "spending", "budget"]),
        "receipts" => ("finance", &["receipts", "hsa", "medical", "charitable", "taxes"]),
        "recipes" => ("kitchen", &["recipes", "cooking", "cookbooks", "kitchen"]),
        _ => ("household", &[]),
    }
}

/// Builds the offline fallback catalog directly from embedded `examples/*`.
pub fn builtin_index() -> RegistryIndex {
    let mut grouped: BTreeMap<&str, Files> = BTreeMap::new();
    for &(app_id, path, content) in EXAMPLES {
        grouped
            .entry(app_id)
            .or_default()
            .insert(path.to_string(), content.as_bytes().to_vec());
    }
    let mut apps = Vec::new();
    for (app_id, files) in grouped {
        let Some(manifest_bytes) = files.get("manifest.json") else {
            continue;
        };
        let Ok(manifest) = Manifest::parse(manifest_bytes) else {
            continue;
        };
        let (category, tags) = builtin_metadata(app_id);
        apps.push(RegistryEntry {
            id: manifest.id.clone(),
            kind: "bundle".to_string(),
            display_name: manifest.display_name.clone(),
            summary: manifest.description.clone(),
            author: "homestead".to_string(),
            category: category.to_string(),
            tags: tags.iter().map(|s| (*s).to_string()).collect(),
            version: Some(manifest.version.clone()),
            source: Some(BundleSource {
                github: DEFAULT_REGISTRY_REPO.to_string(),
                commit: None,
                path: format!("examples/{app_id}"),
            }),
            bundle_sha256: Some(steward::bundle_sha256(&files)),
            permissions: manifest.permissions.clone(),
            collections: manifest
                .collections
                .iter()
                .map(|c| c.name.clone())
                .collect(),
            emits: Vec::new(),
            homepage: Some(format!(
                "https://github.com/{DEFAULT_REGISTRY_REPO}/tree/main/examples/{app_id}"
            )),
            links: None,
        });
    }
    RegistryIndex {
        apps,
        advisories: Vec::new(),
    }
}

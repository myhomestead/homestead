//! CLI helpers for the GitHub App Registry (`registry validate`, `registry build-index`, `publish`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use homestead_core::app::Manifest;
use homestead_core::registry::{
    build_index_json, validate_advisories, validate_bundle_against_entry, validate_commit_sha,
    validate_entry, validate_github_repo, validate_rel_path, AdvisoriesFile, BundleSource,
    RegistryEntry, DEFAULT_REGISTRY_REPO,
};
use homestead_core::steward::{self, Note};
use serde_json::Value;

use crate::{read_bundle, Result};

/// Forbidden trust/badge field names (Homestead never displays trust/verified badges).
const FORBIDDEN_BADGE_KEYS: &[&str] = &["verified", "trusted", "unverified", "trust", "trust_level"];

/// Summary returned by [`validate_registry`].
#[derive(Debug, Clone)]
pub struct ValidationReport {
    pub apps_checked: usize,
    pub advisories_checked: usize,
    pub notes: Vec<(String, Note)>,
}

/// Options for [`publish_bundle`].
#[derive(Debug, Clone)]
pub struct PublishOptions {
    pub github: String,
    pub commit: String,
    pub category: Option<String>,
    pub author: Option<String>,
    pub summary: Option<String>,
    pub path: Option<String>,
}

/// Output of [`publish_bundle`].
#[derive(Debug, Clone)]
pub struct PublishOutput {
    pub entry: RegistryEntry,
    pub json: String,
    pub notes: Vec<Note>,
}

fn repo_root_for(registry_dir: &Path) -> PathBuf {
    let abs = std::fs::canonicalize(registry_dir).unwrap_or_else(|_| registry_dir.to_path_buf());
    abs.parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

struct LoadedRegistry {
    entries: Vec<RegistryEntry>,
    advisories: AdvisoriesFile,
    notes: Vec<(String, Note)>,
}

fn load_entries_and_advisories(registry_dir: &Path) -> Result<LoadedRegistry> {
    let apps_dir = registry_dir.join("apps");
    if !apps_dir.is_dir() {
        return Err(format!("{} is not a directory", apps_dir.display()));
    }
    let repo_root = repo_root_for(registry_dir);

    let mut files: Vec<PathBuf> = std::fs::read_dir(&apps_dir)
        .map_err(|e| format!("can't read {}: {e}", apps_dir.display()))?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();
    files.sort();

    let mut entries = Vec::new();
    let mut seen_ids = BTreeSet::new();
    let mut all_notes = Vec::new();

    for path in files {
        let raw_text = std::fs::read_to_string(&path)
            .map_err(|e| format!("can't read {}: {e}", path.display()))?;
        let raw_val: Value = serde_json::from_str(&raw_text)
            .map_err(|e| format!("{} isn't valid JSON: {e}", path.display()))?;
        if let Some(obj) = raw_val.as_object() {
            for forbidden in FORBIDDEN_BADGE_KEYS {
                if obj.contains_key(*forbidden) {
                    return Err(format!(
                        "{}: forbidden field \"{forbidden}\" (Homestead does not use trust/verified badges)",
                        path.display()
                    ));
                }
            }
        }
        let entry: RegistryEntry = serde_json::from_value(raw_val)
            .map_err(|e| format!("{} doesn't match registry entry schema: {e}", path.display()))?;

        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if stem != entry.id {
            return Err(format!(
                "{}: filename stem \"{stem}\" must match entry id \"{}\"",
                path.display(),
                entry.id
            ));
        }
        if !seen_ids.insert(entry.id.clone()) {
            return Err(format!("duplicate app id \"{}\"", entry.id));
        }

        validate_entry(&entry).map_err(|e| format!("{}: {e}", path.display()))?;

        if entry.kind == "bundle" {
            if let Some(ref src) = entry.source {
                if src.github == DEFAULT_REGISTRY_REPO {
                    let bundle_dir = if src.path == "." {
                        repo_root.clone()
                    } else {
                        repo_root.join(&src.path)
                    };
                    let bundle_files = read_bundle(&bundle_dir).map_err(|e| {
                        format!(
                            "{}: failed to read in-repo bundle at {}: {e}",
                            path.display(),
                            bundle_dir.display()
                        )
                    })?;
                    let (_manifest, notes) = validate_bundle_against_entry(&entry, &bundle_files)
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                    for note in notes {
                        all_notes.push((entry.id.clone(), note));
                    }
                }
            }
        }

        entries.push(entry);
    }

    let advisories_path = registry_dir.join("advisories.json");
    let adv_text = std::fs::read_to_string(&advisories_path)
        .map_err(|e| format!("can't read {}: {e}", advisories_path.display()))?;
    let advisories: AdvisoriesFile = serde_json::from_str(&adv_text)
        .map_err(|e| format!("{} isn't valid JSON: {e}", advisories_path.display()))?;
    validate_advisories(&advisories)
        .map_err(|e| format!("{}: {e}", advisories_path.display()))?;

    entries.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(LoadedRegistry {
        entries,
        advisories,
        notes: all_notes,
    })
}

/// Validates every entry in `registry/apps/*.json`, `registry/advisories.json`,
/// in-repo bundles (manifest, policy, `bundle_sha256`, Steward review), and
/// verifies `registry/index.json` matches the deterministic build output.
pub fn validate_registry(registry_dir: &Path) -> Result<ValidationReport> {
    let loaded = load_entries_and_advisories(registry_dir)?;
    let expected_index =
        build_index_json(loaded.entries.clone(), loaded.advisories.advisories.clone())
            .map_err(|e| e.to_string())?;

    let index_path = registry_dir.join("index.json");
    let actual_index = std::fs::read_to_string(&index_path).map_err(|e| {
        format!(
            "can't read {} (run `homestead registry build-index`): {e}",
            index_path.display()
        )
    })?;
    if actual_index != expected_index {
        return Err(format!(
            "{} is out of date; run `homestead registry build-index` to regenerate it",
            index_path.display()
        ));
    }

    Ok(ValidationReport {
        apps_checked: loaded.entries.len(),
        advisories_checked: loaded.advisories.advisories.len(),
        notes: loaded.notes,
    })
}

/// Deterministically builds and writes `<registry_dir>/index.json`.
pub fn build_registry_index(registry_dir: &Path) -> Result<PathBuf> {
    let loaded = load_entries_and_advisories(registry_dir)?;
    let index_json = build_index_json(loaded.entries, loaded.advisories.advisories)
        .map_err(|e| e.to_string())?;
    let index_path = registry_dir.join("index.json");
    std::fs::write(&index_path, index_json)
        .map_err(|e| format!("can't write {}: {e}", index_path.display()))?;
    Ok(index_path)
}

/// Validates a local app folder and generates a ready-to-PR `registry/apps/<id>.json`.
pub fn publish_bundle(dir: &Path, opts: &PublishOptions) -> Result<PublishOutput> {
    validate_github_repo(&opts.github).map_err(|e| e.to_string())?;
    validate_commit_sha(&opts.commit).map_err(|e| e.to_string())?;
    let rel_path = opts.path.clone().unwrap_or_else(|| ".".to_string());
    validate_rel_path(&rel_path).map_err(|e| e.to_string())?;

    let files = read_bundle(dir)?;
    let manifest = Manifest::parse(&files["manifest.json"]).map_err(|e| e.to_string())?;
    manifest.validate(&files).map_err(|e| e.to_string())?;
    steward::validate_registry_policy(&manifest).map_err(|e| e.to_string())?;

    let digest = steward::bundle_sha256(&files);
    let notes = steward::review(&manifest, &files);

    let owner = opts
        .github
        .split('/')
        .next()
        .unwrap_or("community")
        .to_string();
    let author = opts
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or(owner);
    let category = opts
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("household")
        .to_string();
    let summary = opts
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let d = manifest.description.trim();
            (!d.is_empty()).then(|| d.to_string())
        })
        .unwrap_or_else(|| manifest.display_name.clone());

    let entry = RegistryEntry {
        id: manifest.id.clone(),
        kind: "bundle".to_string(),
        display_name: manifest.display_name.clone(),
        summary,
        author,
        category,
        tags: Vec::new(),
        version: Some(manifest.version.clone()),
        source: Some(BundleSource {
            github: opts.github.clone(),
            commit: Some(opts.commit.clone()),
            path: rel_path,
        }),
        bundle_sha256: Some(digest),
        permissions: manifest.permissions.clone(),
        collections: manifest
            .collections
            .iter()
            .map(|c| c.name.clone())
            .collect(),
        emits: Vec::new(),
        homepage: Some(format!("https://github.com/{}", opts.github)),
        links: None,
    };

    validate_entry(&entry).map_err(|e| e.to_string())?;
    validate_bundle_against_entry(&entry, &files).map_err(|e| e.to_string())?;

    let mut json = serde_json::to_string_pretty(&entry).map_err(|e| e.to_string())?;
    json.push('\n');

    Ok(PublishOutput { entry, json, notes })
}

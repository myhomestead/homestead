//! On-disk workspace for a user's Homestead (default `~/homestead`).
//!
//! Layout:
//! - `~/homestead/apps/<id>/` — live installed apps (code edits are served
//!   immediately; `manifest.json` changes wait for explicit admin sync)
//! - `~/homestead/data/` — private SQLite DB, blobs, local sign-in key, and
//!   default encrypted backups (gitignored)
//! - `~/homestead/.homestead/` — live generated `schema.json`, `homestead.d.ts`,
//!   and `modules.d.ts`
//! - `~/homestead/.mcp.json` — auto-generated MCP config for Claude Code / Cursor
//! - `~/homestead/README.md`, `AGENTS.md`, `CLAUDE.md`, `.gitignore`,
//!   `.agents/skills/`, `.claude/skills/`

use std::collections::{BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::app::{check_file_path, Files, Manifest, MAX_BUNDLE_BYTES};
use crate::{Error, Result};

/// SQLite `settings` key storing a custom user-configured Homestead workspace directory.
pub const APPS_DIR_SETTING: &str = "apps_dir";

/// Visible default folder name created in the user's home directory (`~/homestead`).
pub const DEFAULT_WORKSPACE_DIR_NAME: &str = "homestead";

/// Returns the user's default Homestead workspace folder (`~/homestead`).
pub fn default_workspace_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    if home.is_empty() {
        return None;
    }
    Some(PathBuf::from(home).join(DEFAULT_WORKSPACE_DIR_NAME))
}

/// Alias kept for callers resolving the default workspace directory.
pub fn default_visible_apps_dir() -> Option<PathBuf> {
    default_workspace_dir()
}

/// Directory or file names inside an app folder that are never part of the app
/// bundle (agent instructions, IDE scaffolding, VCS, package managers, dotfiles).
pub fn is_ignored_entry(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules" | "AGENTS.md" | "CLAUDE.md" | "tsconfig.json"
        )
}

/// Validates and (if its parent exists) creates a user-chosen Apps directory.
pub fn validate_apps_dir(raw: &str) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::invalid("apps folder path cannot be empty"));
    }
    let p = PathBuf::from(trimmed);
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(Error::invalid(
            "apps folder must be an absolute path without '..'",
        ));
    }
    if p.parent().is_none() {
        return Err(Error::invalid(
            "apps folder cannot be the filesystem root directory",
        ));
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home_path = PathBuf::from(home);
        let canon_home = std::fs::canonicalize(&home_path).unwrap_or(home_path);
        let canon_target = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if canon_target == canon_home {
            return Err(Error::invalid(
                "choose a dedicated subfolder for your Homestead apps, not your home directory itself",
            ));
        }
    }
    if p.is_dir() {
        // Existing directory: verify readable.
        std::fs::read_dir(&p).map_err(|e| {
            Error::invalid(format!("can't read apps folder {}: {e}", p.display()))
        })?;
    } else if p.exists() {
        return Err(Error::invalid(
            "apps folder must be a directory, not a file",
        ));
    } else if p.parent().is_some_and(|parent| parent.is_dir()) {
        std::fs::create_dir(&p).map_err(|e| {
            Error::invalid(format!("can't create apps folder {}: {e}", p.display()))
        })?;
    } else {
        return Err(Error::invalid(
            "apps folder must be an existing directory (or inside an existing parent directory)",
        ));
    }
    Ok(p)
}

fn ensure_contained(app_dir: &Path, target: &Path) -> Result<()> {
    let canon_root = std::fs::canonicalize(app_dir)
        .map_err(|e| Error::Internal(format!("can't resolve {}: {e}", app_dir.display())))?;
    let canon_target = std::fs::canonicalize(target)
        .map_err(|e| Error::Internal(format!("can't resolve {}: {e}", target.display())))?;
    if !canon_target.starts_with(&canon_root) {
        return Err(Error::PermissionDenied(
            "file path escapes the app directory".into(),
        ));
    }
    Ok(())
}

/// Validates a relative path within an app directory and rejects ignored names
/// or symlink escapes.
pub fn safe_resolve_app_file(app_dir: &Path, rel_path: &str) -> Result<PathBuf> {
    check_file_path(rel_path)?;
    if rel_path.split('/').any(is_ignored_entry) {
        return Err(Error::NotFound(format!("{rel_path} is not a bundle file")));
    }
    let target = app_dir.join(rel_path);
    if target.symlink_metadata().is_ok() {
        ensure_contained(app_dir, &target)?;
    }
    Ok(target)
}

/// Reads a single bundle file directly from an app's directory on disk.
pub fn read_file_from_dir(app_dir: &Path, rel_path: &str) -> Result<Option<Vec<u8>>> {
    let target = match safe_resolve_app_file(app_dir, rel_path) {
        Ok(p) => p,
        Err(Error::NotFound(_)) => return Ok(None),
        Err(e) => return Err(e),
    };
    let Ok(meta) = std::fs::metadata(&target) else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Ok(None);
    }
    ensure_contained(app_dir, &target)?;
    let bytes = std::fs::read(&target)
        .map_err(|e| Error::Internal(format!("can't read {}: {e}", target.display())))?;
    Ok(Some(bytes))
}

fn walk_bundle_paths(
    canon_root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            return Err(Error::Internal(format!(
                "can't read {}: {e}",
                dir.display()
            )))
        }
    };
    let mut items: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    items.sort_by_key(|e| e.file_name());
    for entry in items {
        let name = entry.file_name().to_string_lossy().to_string();
        if is_ignored_entry(&name) {
            continue;
        }
        let path = entry.path();
        let Ok(canon) = std::fs::canonicalize(&path) else {
            continue;
        };
        if !canon.starts_with(canon_root) {
            // Never follow symlinks outside the app directory.
            continue;
        }
        let Ok(meta) = std::fs::metadata(&canon) else {
            continue;
        };
        if meta.is_dir() {
            walk_bundle_paths(canon_root, &canon, out)?;
        } else if meta.is_file() {
            let Ok(rel_path) = canon.strip_prefix(canon_root) else {
                continue;
            };
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            if check_file_path(&rel).is_ok() {
                out.push((rel, canon));
            }
        }
    }
    Ok(())
}

/// Lists all valid bundle file paths currently in an app's directory on disk.
pub fn list_file_paths_in_dir(app_dir: &Path) -> Result<BTreeSet<String>> {
    if !app_dir.is_dir() {
        return Ok(BTreeSet::new());
    }
    let canon_root = std::fs::canonicalize(app_dir)
        .map_err(|e| Error::Internal(format!("can't resolve {}: {e}", app_dir.display())))?;
    let mut found = Vec::new();
    walk_bundle_paths(&canon_root, &canon_root, &mut found)?;
    Ok(found.into_iter().map(|(rel, _)| rel).collect())
}

/// Reads all valid bundle files currently in an app's directory on disk.
pub fn read_bundle_from_dir(app_dir: &Path) -> Result<Files> {
    if !app_dir.is_dir() {
        return Ok(Files::new());
    }
    let canon_root = std::fs::canonicalize(app_dir)
        .map_err(|e| Error::Internal(format!("can't resolve {}: {e}", app_dir.display())))?;
    let mut found = Vec::new();
    walk_bundle_paths(&canon_root, &canon_root, &mut found)?;
    let mut files = Files::new();
    let mut total = 0usize;
    for (rel, full) in found {
        let bytes = std::fs::read(&full)
            .map_err(|e| Error::Internal(format!("can't read {}: {e}", full.display())))?;
        total += bytes.len();
        if total > MAX_BUNDLE_BYTES {
            return Err(Error::invalid("app folder exceeds maximum 50 MB bundle size"));
        }
        files.insert(rel, bytes);
    }
    Ok(files)
}

/// Writes `files` into `app_dir`, removing stale non-ignored bundle files while
/// preserving hidden/tool entries (`.git`, `.homestead`, `node_modules`, etc.).
pub fn write_bundle_to_dir(app_dir: &Path, files: &Files) -> Result<()> {
    std::fs::create_dir_all(app_dir)
        .map_err(|e| Error::Internal(format!("can't create {}: {e}", app_dir.display())))?;
    let canon_root = std::fs::canonicalize(app_dir)
        .map_err(|e| Error::Internal(format!("can't resolve {}: {e}", app_dir.display())))?;

    for (rel, content) in files {
        check_file_path(rel)?;
        let target = app_dir.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| Error::Internal(format!("can't create {}: {e}", parent.display())))?;
        }
        write_if_changed(&target, content)?;
    }

    // Remove non-ignored files that are no longer part of the bundle.
    let mut existing = Vec::new();
    walk_bundle_paths(&canon_root, &canon_root, &mut existing)?;
    for (rel, full) in existing {
        if !files.contains_key(&rel) {
            let _ = std::fs::remove_file(full);
        }
    }
    prune_empty_dirs(&canon_root);
    Ok(())
}

fn prune_empty_dirs(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy().to_string();
        if is_ignored_entry(&name) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() && !path.is_symlink() {
            prune_empty_dirs(&path);
            let _ = std::fs::remove_dir(&path);
        }
    }
}

/// Recursively copies `src` into `dst` (used when relocating the Apps directory).
/// Skips symlinks that escape `src`.
pub fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    let canon_src = std::fs::canonicalize(src)
        .map_err(|e| Error::Internal(format!("can't resolve {}: {e}", src.display())))?;
    copy_dir_inner(&canon_src, &canon_src, dst)
}

fn copy_dir_inner(canon_root: &Path, cur: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)
        .map_err(|e| Error::Internal(format!("can't create {}: {e}", dst.display())))?;
    let entries = std::fs::read_dir(cur)
        .map_err(|e| Error::Internal(format!("can't read {}: {e}", cur.display())))?;
    for entry in entries.filter_map(|e| e.ok()) {
        let path = entry.path();
        let Ok(canon) = std::fs::canonicalize(&path) else {
            continue;
        };
        if !canon.starts_with(canon_root) {
            continue;
        }
        let target = dst.join(entry.file_name());
        let Ok(meta) = std::fs::metadata(&canon) else {
            continue;
        };
        if meta.is_dir() {
            copy_dir_inner(canon_root, &canon, &target)?;
        } else if meta.is_file() {
            std::fs::copy(&canon, &target).map_err(|e| {
                Error::Internal(format!(
                    "can't copy {} to {}: {e}",
                    canon.display(),
                    target.display()
                ))
            })?;
        }
    }
    Ok(())
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Ok(existing) = std::fs::read(path) {
        if existing == bytes {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::Internal(format!("can't create {}: {e}", parent.display())))?;
    }
    std::fs::write(path, bytes)
        .map_err(|e| Error::Internal(format!("can't write {}: {e}", path.display())))
}

/// Ensures the Homestead workspace root directory (`~/homestead`) exists and
/// contains `apps/`, `data/`, `README.md`, `.gitignore`, `AGENTS.md`,
/// `CLAUDE.md`, `.homestead/modules.d.ts`, and up-to-date `.agents/skills/` &
/// `.claude/skills/`.
pub fn provision_workspace(workspace_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(workspace_dir).map_err(|e| {
        Error::Internal(format!("can't create {}: {e}", workspace_dir.display()))
    })?;
    std::fs::create_dir_all(workspace_dir.join("apps")).map_err(|e| {
        Error::Internal(format!(
            "can't create {}: {e}",
            workspace_dir.join("apps").display()
        ))
    })?;
    std::fs::create_dir_all(workspace_dir.join("data")).map_err(|e| {
        Error::Internal(format!(
            "can't create {}: {e}",
            workspace_dir.join("data").display()
        ))
    })?;

    let readme = workspace_dir.join("README.md");
    if !readme.exists() {
        write_if_changed(&readme, crate::skills::WORKSPACE_README_MD.as_bytes())?;
    }
    let gitignore = workspace_dir.join(".gitignore");
    if !gitignore.exists() {
        write_if_changed(&gitignore, crate::skills::WORKSPACE_GITIGNORE.as_bytes())?;
    }

    // Managed instructions always stay fresh under `.homestead/AGENTS.md`, while
    // the root `AGENTS.md` and `CLAUDE.md` are created once so household notes
    // added by the user are never overwritten on restart.
    write_if_changed(
        &workspace_dir.join(".homestead").join("AGENTS.md"),
        crate::skills::WORKSPACE_MANAGED_AGENTS_MD.as_bytes(),
    )?;
    let agents_md = workspace_dir.join("AGENTS.md");
    if !agents_md.exists() {
        write_if_changed(&agents_md, crate::skills::WORKSPACE_AGENTS_MD.as_bytes())?;
    }
    let claude_md = workspace_dir.join("CLAUDE.md");
    if !claude_md.exists() {
        write_if_changed(&claude_md, crate::skills::WORKSPACE_CLAUDE_MD.as_bytes())?;
    }
    write_if_changed(
        &workspace_dir.join(".homestead").join("modules.d.ts"),
        crate::skills::APP_MODULES_DTS.as_bytes(),
    )?;

    for base in [".agents/skills", ".claude/skills"] {
        // Clean up removed legacy skill if present from older installs.
        let _ = std::fs::remove_dir_all(workspace_dir.join(base).join("homestead-mesh-schemas"));
        for skill in crate::skills::SKILLS {
            let path = workspace_dir.join(base).join(skill.id).join("SKILL.md");
            write_if_changed(&path, skill.content.as_bytes())?;
        }
    }
    Ok(())
}

/// Merges the `homestead` entry into `mcpServers` in an MCP JSON config file
/// without clobbering any other MCP servers the user has configured.
fn upsert_mcp_config(path: &Path, mcp_url: &str) -> Result<()> {
    let mut root: serde_json::Value = std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}));

    let obj = root.as_object_mut().expect("root is JSON object");
    if !obj.get("mcpServers").is_some_and(|v| v.is_object()) {
        obj.insert(
            "mcpServers".to_string(),
            serde_json::Value::Object(serde_json::Map::new()),
        );
    }
    if let Some(servers) = obj.get_mut("mcpServers").and_then(|v| v.as_object_mut()) {
        servers.insert(
            "homestead".to_string(),
            serde_json::json!({
                "type": "http",
                "url": mcp_url
            }),
        );
    }

    let formatted = serde_json::to_string_pretty(&root).unwrap_or_default();
    write_if_changed(path, format!("{formatted}\n").as_bytes())
}

/// Writes live workspace-level schema files (`.homestead/schema.json`,
/// `.homestead/homestead.d.ts`, `.homestead/modules.d.ts`,
/// `.homestead/AGENTS.md`) and merges the `homestead` MCP server entry into
/// `.mcp.json` and `.cursor/mcp.json` so editors and AI agents always see
/// up-to-date collections and MCP configuration without losing custom entries.
pub fn provision_workspace_metadata(
    workspace_dir: &Path,
    schema_json: &str,
    homestead_dts: &str,
    mcp_origin: Option<&str>,
) -> Result<()> {
    if !workspace_dir.is_dir() {
        return Ok(());
    }
    let meta_dir = workspace_dir.join(".homestead");
    write_if_changed(&meta_dir.join("schema.json"), schema_json.as_bytes())?;
    write_if_changed(&meta_dir.join("homestead.d.ts"), homestead_dts.as_bytes())?;
    write_if_changed(
        &meta_dir.join("modules.d.ts"),
        crate::skills::APP_MODULES_DTS.as_bytes(),
    )?;
    write_if_changed(
        &meta_dir.join("AGENTS.md"),
        crate::skills::WORKSPACE_MANAGED_AGENTS_MD.as_bytes(),
    )?;
    if let Some(origin) = mcp_origin {
        let mcp_url = format!("{}/mcp", origin.trim_end_matches('/'));
        upsert_mcp_config(&workspace_dir.join(".mcp.json"), &mcp_url)?;
        upsert_mcp_config(&workspace_dir.join(".cursor").join("mcp.json"), &mcp_url)?;
    }
    Ok(())
}

/// Legacy pre-`~/homestead` data or apps locations found on disk when starting
/// a brand-new database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyLocations {
    pub legacy_db: Option<PathBuf>,
    pub legacy_apps_dir: Option<PathBuf>,
}

impl LegacyLocations {
    pub fn is_empty(&self) -> bool {
        self.legacy_db.is_none() && self.legacy_apps_dir.is_none()
    }
}

/// Checks whether legacy pre-`~/homestead` data or app folders exist when
/// `db_path` has not been created yet. Returns empty once `db_path` exists.
pub fn detect_legacy_locations(workspace_dir: &Path, db_path: &Path) -> LegacyLocations {
    let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    else {
        return LegacyLocations {
            legacy_db: None,
            legacy_apps_dir: None,
        };
    };
    detect_legacy_locations_with_home(&home, workspace_dir, db_path)
}

/// Testable core of [`detect_legacy_locations`].
pub fn detect_legacy_locations_with_home(
    home: &Path,
    workspace_dir: &Path,
    db_path: &Path,
) -> LegacyLocations {
    if db_path.exists() {
        return LegacyLocations {
            legacy_db: None,
            legacy_apps_dir: None,
        };
    }

    let candidate_dbs = [
        home.join("Library")
            .join("Application Support")
            .join("dev.myhomestead.homestead2")
            .join("homestead.db"),
        home.join(".local")
            .join("share")
            .join("homestead")
            .join("homestead.db"),
    ];
    let legacy_db = candidate_dbs
        .into_iter()
        .find(|p| p != db_path && p.is_file());

    let candidate_apps = home.join("Homestead Apps");
    let legacy_apps_dir = if candidate_apps != workspace_dir
        && candidate_apps != workspace_dir.join("apps")
        && candidate_apps.is_dir()
        && std::fs::read_dir(&candidate_apps)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                let name = e.file_name();
                let s = name.to_string_lossy();
                !s.starts_with('.') && e.path().is_dir()
            }) {
        Some(candidate_apps)
    } else {
        None
    };

    LegacyLocations {
        legacy_db,
        legacy_apps_dir,
    }
}

/// An unregistered app folder found inside `<workspace>/apps/` that contains a
/// `manifest.json` and is ready for preview & install.
#[derive(Debug, Clone, Serialize)]
pub struct DiscoveredLocalApp {
    pub id: String,
    pub display_name: String,
    pub version: String,
    pub description: String,
    pub disk_path: String,
    pub valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Scans `apps_dir` (`~/homestead/apps/`) for subfolders containing a
/// `manifest.json` whose ID is not yet installed.
pub fn discover_local_apps(
    apps_dir: &Path,
    installed_ids: &HashSet<String>,
) -> Result<Vec<DiscoveredLocalApp>> {
    if !apps_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries: Vec<_> = std::fs::read_dir(apps_dir)
        .map_err(|e| Error::Internal(format!("can't read {}: {e}", apps_dir.display())))?
        .filter_map(|e| e.ok())
        .collect();
    entries.sort_by_key(|e| e.file_name());

    let mut out = Vec::new();
    for entry in entries {
        let folder_name = entry.file_name().to_string_lossy().to_string();
        if is_ignored_entry(&folder_name) || installed_ids.contains(&folder_name) {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() || !path.join("manifest.json").is_file() {
            continue;
        }
        let disk_path = path.to_string_lossy().into_owned();
        match read_bundle_from_dir(&path) {
            Ok(files) => match files.get("manifest.json").ok_or_else(|| Error::invalid("missing manifest.json")).and_then(|raw| Manifest::parse(raw)) {
                Ok(m) => {
                    if installed_ids.contains(&m.id) {
                        continue;
                    }
                    let validation = m.validate(&files);
                    out.push(DiscoveredLocalApp {
                        id: m.id,
                        display_name: m.display_name,
                        version: m.version,
                        description: m.description,
                        disk_path,
                        valid: validation.is_ok(),
                        error: validation.err().map(|e| e.to_string()),
                    });
                }
                Err(e) => {
                    out.push(DiscoveredLocalApp {
                        id: folder_name.clone(),
                        display_name: folder_name,
                        version: String::new(),
                        description: String::new(),
                        disk_path,
                        valid: false,
                        error: Some(e.to_string()),
                    });
                }
            },
            Err(e) => {
                out.push(DiscoveredLocalApp {
                    id: folder_name.clone(),
                    display_name: folder_name,
                    version: String::new(),
                    description: String::new(),
                    disk_path,
                    valid: false,
                    error: Some(e.to_string()),
                });
            }
        }
    }
    Ok(out)
}

/// Writes generated TypeScript definitions and IDE scaffolding inside an app
/// folder (`.homestead/homestead.d.ts`, `.homestead/modules.d.ts`, and
/// `tsconfig.json` if not already present).
pub fn provision_app_ide_files(app_dir: &Path, homestead_dts: &str) -> Result<()> {
    if !app_dir.is_dir() {
        return Ok(());
    }
    let meta_dir = app_dir.join(".homestead");
    write_if_changed(&meta_dir.join("homestead.d.ts"), homestead_dts.as_bytes())?;
    write_if_changed(
        &meta_dir.join("modules.d.ts"),
        crate::skills::APP_MODULES_DTS.as_bytes(),
    )?;
    let tsconfig = app_dir.join("tsconfig.json");
    if !tsconfig.exists() {
        write_if_changed(&tsconfig, crate::skills::APP_TSCONFIG_JSON.as_bytes())?;
    }
    Ok(())
}

/// Bumps the patch component of a `major.minor.patch` version string.
pub fn bump_patch_version(version: &str) -> Option<String> {
    let mut parts = version.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next()?.parse().ok()?;
    let patch: u64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(format!("{major}.{minor}.{}", patch + 1))
}

/// Live comparison between an app's folder on disk and its last installed/signed
/// snapshot in SQLite.
#[derive(Debug, Clone, Serialize)]
pub struct AppDiskStatus {
    pub disk_path: String,
    pub exists_on_disk: bool,
    pub modified_on_disk: bool,
    pub manifest_changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modified_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_files: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use serde_json::json;

    fn sample_bundle(id: &str, version: &str, html: &str) -> Files {
        let manifest = json!({
            "manifest_version": 1,
            "id": id,
            "display_name": "Sample App",
            "version": version,
            "permissions": ["people:read"],
            "pages": {"entry": "index.html"}
        });
        Files::from([
            ("manifest.json".into(), manifest.to_string().into_bytes()),
            ("index.html".into(), html.as_bytes().to_vec()),
        ])
    }

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "homestead-app-disk-test-{label}-{}",
            crate::ids::random(10)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn install_writes_to_disk_and_serves_live_edits_immediately() {
        let root = temp_dir("live");
        let db = root.join("data/homestead.db");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let workspace = root.join("homestead");
        let store = Store::open_with_apps_dir(&db, workspace.clone()).unwrap();

        // Workspace root files, subdirs, and Agent Skills provisioned automatically.
        assert!(workspace.join("README.md").is_file());
        assert!(workspace.join(".gitignore").is_file());
        assert!(workspace.join("AGENTS.md").is_file());
        assert!(workspace.join("CLAUDE.md").is_file());
        assert!(workspace.join("apps").is_dir());
        assert!(workspace.join("data").is_dir());
        for skill in crate::skills::SKILLS {
            assert!(workspace
                .join(".agents/skills")
                .join(skill.id)
                .join("SKILL.md")
                .is_file());
            assert!(workspace
                .join(".claude/skills")
                .join(skill.id)
                .join("SKILL.md")
                .is_file());
        }

        store
            .install_app(&sample_bundle("notes", "1.0.0", "<h1>v1</h1>"), "people/alex")
            .unwrap();
        let app_dir = store.app_dir("notes");
        assert_eq!(app_dir, workspace.join("apps/notes"));
        assert_eq!(
            std::fs::read_to_string(app_dir.join("index.html")).unwrap(),
            "<h1>v1</h1>"
        );

        // Drop a brand-new unregistered app folder into apps/ -> discover_local_apps finds it.
        let unregistered = workspace.join("apps/chores");
        write_bundle_to_dir(&unregistered, &sample_bundle("chores", "1.0.0", "<h1>Chores</h1>"))
            .unwrap();
        let discovered = store.discover_local_apps().unwrap();
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].id, "chores");
        assert!(discovered[0].valid);

        // Edit directly on disk -> immediately live!
        std::fs::write(app_dir.join("index.html"), "<h1>live edit</h1>").unwrap();
        std::fs::write(app_dir.join("extra.css"), "body { color: green; }").unwrap();
        // Ignored entries must never leak into the bundle.
        std::fs::create_dir_all(app_dir.join(".git")).unwrap();
        std::fs::write(app_dir.join(".git/HEAD"), "ref: refs/heads/main").unwrap();
        std::fs::write(app_dir.join("tsconfig.json"), "{}").unwrap();
        std::fs::write(app_dir.join("AGENTS.md"), "# notes").unwrap();

        assert_eq!(
            store.app_file("notes", "index.html").unwrap(),
            b"<h1>live edit</h1>"
        );
        assert_eq!(
            store.app_file("notes", "extra.css").unwrap(),
            b"body { color: green; }"
        );
        assert!(store.app_file("notes", "tsconfig.json").is_err());
        assert!(store.app_file("notes", "AGENTS.md").is_err());

        let paths = store.app_file_paths("notes").unwrap();
        assert!(paths.contains("index.html"));
        assert!(paths.contains("extra.css"));
        assert!(paths.contains("manifest.json"));
        assert!(!paths.contains("tsconfig.json"));
        assert!(!paths.contains("AGENTS.md"));

        let status = store.app_disk_status("notes").unwrap();
        assert!(status.exists_on_disk);
        assert!(status.modified_on_disk);
        assert!(!status.manifest_changed);
        assert_eq!(status.added_files, vec!["extra.css"]);
        assert_eq!(status.modified_files, vec!["index.html"]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn manifest_changes_sync_from_disk_and_rollback_restores_disk() {
        let root = temp_dir("sync-rollback");
        let db = root.join("homestead.db");
        let store = Store::open(&db).unwrap();
        store
            .install_app(&sample_bundle("notes", "1.0.0", "<h1>v1</h1>"), "people/alex")
            .unwrap();

        let app_dir = store.app_dir("notes");
        std::fs::write(app_dir.join("index.html"), "<h1>v2 from disk</h1>").unwrap();
        // Update display_name in manifest.json without bumping version manually.
        let updated_manifest = json!({
            "manifest_version": 1,
            "id": "notes",
            "display_name": "Family Notes",
            "version": "1.0.0",
            "permissions": ["people:read"],
            "pages": {"entry": "index.html"}
        });
        std::fs::write(
            app_dir.join("manifest.json"),
            serde_json::to_vec_pretty(&updated_manifest).unwrap(),
        )
        .unwrap();

        let status = store.app_disk_status("notes").unwrap();
        assert!(status.manifest_changed);
        assert!(status.manifest_error.is_none());

        let preview = store.preview_sync_from_disk("notes").unwrap();
        assert_eq!(preview.version, "1.0.1");
        assert_eq!(preview.display_name, "Family Notes");
        let diff = preview.file_diff.unwrap();
        assert!(diff.modified.contains(&"index.html".to_string()));
        assert!(diff.modified.contains(&"manifest.json".to_string()));

        let synced = store
            .sync_from_disk("notes", "people/alex")
            .unwrap();
        assert_eq!(synced.version.as_deref(), Some("1.0.1"));
        assert_eq!(synced.display_name, "Family Notes");

        let status_after = store.app_disk_status("notes").unwrap();
        assert!(!status_after.modified_on_disk);
        assert!(!status_after.manifest_changed);

        // Rollback restores v1.0.0 files on disk too.
        store.rollback_app("notes", "1.0.0").unwrap();
        assert_eq!(
            std::fs::read_to_string(app_dir.join("index.html")).unwrap(),
            "<h1>v1</h1>"
        );
        assert_eq!(store.app_file("notes", "index.html").unwrap(), b"<h1>v1</h1>");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn set_apps_dir_migrates_live_edits_and_persists_across_reopen() {
        let root = temp_dir("relocate");
        let db = root.join("homestead.db");
        let custom = root.join("Custom Apps");
        {
            let store = Store::open(&db).unwrap();
            store
                .install_app(&sample_bundle("notes", "1.0.0", "<h1>v1</h1>"), "people/alex")
                .unwrap();
            std::fs::write(store.app_dir("notes").join("index.html"), "<h1>edited</h1>").unwrap();

            let moved = store.set_apps_dir(Some(custom.to_str().unwrap())).unwrap();
            assert_eq!(moved, custom);
            assert!(custom.join("AGENTS.md").is_file());
            assert!(custom.join("README.md").is_file());
            assert!(custom.join(".gitignore").is_file());
            assert_eq!(
                std::fs::read_to_string(custom.join("apps/notes/index.html")).unwrap(),
                "<h1>edited</h1>"
            );
            assert_eq!(store.app_file("notes", "index.html").unwrap(), b"<h1>edited</h1>");
        }

        // Reopen DB: remembers custom workspace dir.
        let reopened = Store::open(&db).unwrap();
        assert_eq!(reopened.workspace_dir(), custom);
        assert_eq!(reopened.apps_dir(), custom.join("apps"));
        assert_eq!(
            reopened.app_file("notes", "index.html").unwrap(),
            b"<h1>edited</h1>"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escaping_app_dir_is_rejected() {
        let root = temp_dir("symlink");
        let secret = root.join("secret.txt");
        std::fs::write(&secret, "top-secret").unwrap();

        let db = root.join("homestead.db");
        let store = Store::open(&db).unwrap();
        store
            .install_app(&sample_bundle("notes", "1.0.0", "<h1>ok</h1>"), "people/alex")
            .unwrap();

        let link = store.app_dir("notes").join("leak.txt");
        std::os::unix::fs::symlink(&secret, &link).unwrap();

        assert!(store.app_file("notes", "leak.txt").is_err());
        let paths = store.app_file_paths("notes").unwrap();
        assert!(!paths.contains("leak.txt"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn backup_and_restore_preserves_live_disk_edits() {
        let root = temp_dir("backup-restore");
        let db1 = root.join("one.db");
        let db2 = root.join("two.db");
        let store1 = Store::open(&db1).unwrap();
        let key = store1.create_recovery_key().unwrap();
        store1
            .install_app(&sample_bundle("notes", "1.0.0", "<h1>v1</h1>"), "people/alex")
            .unwrap();
        std::fs::write(
            store1.app_dir("notes").join("index.html"),
            "<h1>live edit backed up</h1>",
        )
        .unwrap();

        let mut buf = Vec::new();
        store1.write_backup(&mut buf).unwrap();

        let store2 = Store::open(&db2).unwrap();
        store2.restore_backup(&mut buf.as_slice(), &key).unwrap();
        assert_eq!(
            store2.app_file("notes", "index.html").unwrap(),
            b"<h1>live edit backed up</h1>"
        );
        assert_eq!(
            std::fs::read_to_string(store2.app_dir("notes").join("index.html")).unwrap(),
            "<h1>live edit backed up</h1>"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn workspace_provisioning_merges_mcp_and_preserves_user_agents_md() {
        let root = temp_dir("mcp-and-agents");
        let ws = root.join("homestead");
        provision_workspace(&ws).unwrap();

        // User adds custom household notes to AGENTS.md and a second MCP server to .mcp.json.
        let custom_agents = "@.homestead/AGENTS.md\n\n## Household Notes\n- Use USD.\n";
        std::fs::write(ws.join("AGENTS.md"), custom_agents).unwrap();
        std::fs::write(
            ws.join(".mcp.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "mcpServers": {
                    "github": { "command": "gh-mcp" }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        // Re-provision workspace and metadata.
        provision_workspace(&ws).unwrap();
        provision_workspace_metadata(
            &ws,
            r#"{"collections":[]}"#,
            "// types",
            Some("http://localhost:8787"),
        )
        .unwrap();

        // User notes in AGENTS.md survive while managed .homestead/AGENTS.md stays up to date.
        assert_eq!(std::fs::read_to_string(ws.join("AGENTS.md")).unwrap(), custom_agents);
        assert!(ws.join(".homestead/AGENTS.md").is_file());

        // .mcp.json preserves the existing "github" server while adding "homestead".
        let mcp: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(ws.join(".mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp["mcpServers"]["github"]["command"], "gh-mcp");
        assert_eq!(
            mcp["mcpServers"]["homestead"]["url"],
            "http://localhost:8787/mcp"
        );

        // .cursor/mcp.json is also provisioned with the homestead entry.
        let cursor_mcp: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(ws.join(".cursor/mcp.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            cursor_mcp["mcpServers"]["homestead"]["url"],
            "http://localhost:8787/mcp"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_locations_detected_only_when_new_db_missing() {
        let root = temp_dir("legacy-detect");
        let fake_home = root.join("home");
        let old_db = fake_home
            .join("Library/Application Support/dev.myhomestead.homestead2/homestead.db");
        std::fs::create_dir_all(old_db.parent().unwrap()).unwrap();
        std::fs::write(&old_db, b"legacy").unwrap();

        let old_apps = fake_home.join("Homestead Apps");
        std::fs::create_dir_all(old_apps.join("grocery-list")).unwrap();

        let new_ws = fake_home.join("homestead");
        let new_db = new_ws.join("data/homestead.db");

        let found = detect_legacy_locations_with_home(&fake_home, &new_ws, &new_db);
        assert_eq!(found.legacy_db.as_deref(), Some(old_db.as_path()));
        assert_eq!(found.legacy_apps_dir.as_deref(), Some(old_apps.as_path()));

        // Once the new DB exists, no startup notice is emitted.
        std::fs::create_dir_all(new_db.parent().unwrap()).unwrap();
        std::fs::write(&new_db, b"new").unwrap();
        let after = detect_legacy_locations_with_home(&fake_home, &new_ws, &new_db);
        assert!(after.is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }
}

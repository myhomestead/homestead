//! On-disk storage for installed Homestead apps and Agent Skills.
//!
//! Installed apps live directly in a user-configurable directory (by default
//! `~/Homestead Apps` when running `homestead-hub`, or `<db>.apps` when using
//! `Store::open` directly). Edits to code files (`.tsx`, `.ts`, `.js`, `.css`,
//! `.html`, `handlers/*.js`) are served live immediately, while changes to
//! `manifest.json` (permissions, collections, handlers, surfaces) require
//! explicit admin sync/approval so disk edits cannot silently escalate scopes.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::app::{check_file_path, Files, MAX_BUNDLE_BYTES};
use crate::{Error, Result};

/// SQLite `settings` key storing a custom user-configured Apps directory.
pub const APPS_DIR_SETTING: &str = "apps_dir";

/// Visible default folder name created in the user's home directory.
pub const DEFAULT_VISIBLE_APPS_FOLDER_NAME: &str = "Homestead Apps";

/// Returns the user's visible default Homestead Apps folder (`~/Homestead Apps`).
pub fn default_visible_apps_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    if home.is_empty() {
        return None;
    }
    Some(PathBuf::from(home).join(DEFAULT_VISIBLE_APPS_FOLDER_NAME))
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

/// Ensures the Homestead Apps root directory exists and contains up-to-date
/// `AGENTS.md`, `CLAUDE.md`, `.agents/skills/`, and `.claude/skills/`.
pub fn provision_workspace(apps_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(apps_dir)
        .map_err(|e| Error::Internal(format!("can't create {}: {e}", apps_dir.display())))?;
    write_if_changed(
        &apps_dir.join("AGENTS.md"),
        crate::skills::WORKSPACE_AGENTS_MD.as_bytes(),
    )?;
    write_if_changed(
        &apps_dir.join("CLAUDE.md"),
        crate::skills::WORKSPACE_CLAUDE_MD.as_bytes(),
    )?;
    for skill in crate::skills::SKILLS {
        for base in [".agents/skills", ".claude/skills"] {
            let path = apps_dir.join(base).join(skill.id).join("SKILL.md");
            write_if_changed(&path, skill.content.as_bytes())?;
        }
    }
    Ok(())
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
        let db = root.join("homestead.db");
        let apps = root.join("Homestead Apps");
        let store = Store::open_with_apps_dir(&db, apps.clone()).unwrap();

        // Workspace skills & root docs provisioned automatically.
        assert!(apps.join("AGENTS.md").is_file());
        assert!(apps.join("CLAUDE.md").is_file());
        for skill in crate::skills::SKILLS {
            assert!(apps
                .join(".agents/skills")
                .join(skill.id)
                .join("SKILL.md")
                .is_file());
            assert!(apps
                .join(".claude/skills")
                .join(skill.id)
                .join("SKILL.md")
                .is_file());
        }

        store
            .install_app(&sample_bundle("notes", "1.0.0", "<h1>v1</h1>"), "people/alex")
            .unwrap();
        let app_dir = store.app_dir("notes");
        assert_eq!(app_dir, apps.join("notes"));
        assert_eq!(
            std::fs::read_to_string(app_dir.join("index.html")).unwrap(),
            "<h1>v1</h1>"
        );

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
            .sync_from_disk("notes", "people/alex", &std::collections::HashMap::new())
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
            assert_eq!(
                std::fs::read_to_string(custom.join("notes/index.html")).unwrap(),
                "<h1>edited</h1>"
            );
            assert_eq!(store.app_file("notes", "index.html").unwrap(), b"<h1>edited</h1>");
        }

        // Reopen DB: remembers custom apps_dir.
        let reopened = Store::open(&db).unwrap();
        assert_eq!(reopened.apps_dir(), custom);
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
}

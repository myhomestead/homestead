//! Local and GitHub Blueprint loading, safe tarball extraction, and CLI plan formatting.

use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use homestead_core::{
    expand_env_vars, parse_manifest, ManifestV1, MintedCredential, BlueprintPlan, PlanAction,
};
use tar::Archive;

const MAX_TARBALL_BYTES: u64 = 32 * 1024 * 1024;
const MAX_BLUEPRINT_FILES: usize = 2_000;

/// A manifest loaded from a local path or fetched from GitHub.
pub struct LoadedBlueprint {
    pub raw_manifest: String,
    pub manifest: ManifestV1,
    pub resolved_site_dir: Option<PathBuf>,
    pub source: String,
    pub is_remote: bool,
}

/// Loads a Blueprint from a local file, local directory, or `github:owner/repo[/subdir][@ref]`.
pub fn load_blueprint(target: &str, cache_base: &Path) -> Result<LoadedBlueprint, String> {
    if let Some(gh_spec) = target.strip_prefix("github:") {
        return fetch_github_blueprint(gh_spec, cache_base);
    }

    let path = PathBuf::from(target);
    let manifest_path = find_manifest_file(&path)?;
    let root_dir = manifest_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let canon_root = std::fs::canonicalize(&root_dir).unwrap_or(root_dir);
    let raw = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("could not read {}: {e}", manifest_path.display()))?;
    let expanded =
        expand_env_vars(&raw, |k| std::env::var(k).ok()).map_err(|e| e.to_string())?;
    let manifest = parse_manifest(&expanded).map_err(|e| e.to_string())?;
    let resolved_site_dir = resolve_site_dir(&canon_root, &manifest)?;

    Ok(LoadedBlueprint {
        raw_manifest: expanded,
        manifest,
        resolved_site_dir,
        source: format!("local:{}", canon_root.display()),
        is_remote: false,
    })
}

/// Finds `homestead.yaml`, `homestead.yml`, or `homestead.json` in `path` (or uses `path` if a file).
pub fn find_manifest_file(path: &Path) -> Result<PathBuf, String> {
    if path.is_file() {
        return Ok(path.to_path_buf());
    }
    if path.is_dir() {
        for name in ["homestead.yaml", "homestead.yml", "homestead.json"] {
            let cand = path.join(name);
            if cand.is_file() {
                return Ok(cand);
            }
        }
        return Err(format!(
            "no homestead.yaml, homestead.yml, or homestead.json found in {}",
            path.display()
        ));
    }
    Err(format!("manifest path does not exist: {}", path.display()))
}

fn resolve_site_dir(blueprint_root: &Path, manifest: &ManifestV1) -> Result<Option<PathBuf>, String> {
    let Some(site) = &manifest.site else {
        return Ok(None);
    };
    let joined = blueprint_root.join(&site.dir);
    let canon = std::fs::canonicalize(&joined).map_err(|e| {
        format!(
            "site.dir \"{}\" (resolved to {}) does not exist: {e}",
            site.dir,
            joined.display()
        )
    })?;
    if !canon.starts_with(blueprint_root) {
        return Err(format!(
            "site.dir \"{}\" escapes blueprint directory {}",
            site.dir,
            blueprint_root.display()
        ));
    }
    if !canon.is_dir() {
        return Err(format!("site.dir \"{}\" is not a directory", site.dir));
    }
    Ok(Some(canon))
}

fn valid_github_ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !s.starts_with('.')
        && !s.contains("..")
}

fn fetch_github_blueprint(spec: &str, cache_base: &Path) -> Result<LoadedBlueprint, String> {
    let (path_part, git_ref) = match spec.split_once('@') {
        Some((p, r)) if !r.trim().is_empty() => (p, r.trim()),
        _ => (spec, "HEAD"),
    };
    let parts: Vec<&str> = path_part.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 {
        return Err(format!(
            "invalid GitHub blueprint \"{spec}\": expected github:owner/repo[/subdir][@ref]"
        ));
    }
    let owner = parts[0];
    let repo = parts[1];
    let subdir_parts = &parts[2..];
    if !valid_github_ident(owner) || !valid_github_ident(repo) {
        return Err(format!("invalid GitHub owner/repo: {owner}/{repo}"));
    }
    if !git_ref
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
        || git_ref.contains("..")
    {
        return Err(format!("invalid GitHub ref \"{git_ref}\""));
    }
    for seg in subdir_parts {
        if !valid_github_ident(seg) {
            return Err(format!("invalid GitHub subdirectory segment \"{seg}\""));
        }
    }

    let url = format!("https://codeload.github.com/{owner}/{repo}/tar.gz/{git_ref}");
    println!("Fetching blueprint from {url} ...");

    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(60))
        .build();
    let resp = agent
        .get(&url)
        .set("User-Agent", concat!("homestead-cli/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| format!("failed to fetch {url}: {e}"))?;

    let mut limited = resp.into_reader().take(MAX_TARBALL_BYTES + 1);
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|e| format!("failed reading GitHub tarball: {e}"))?;
    if bytes.len() as u64 > MAX_TARBALL_BYTES {
        return Err(format!(
            "GitHub blueprint archive exceeds {} MiB limit",
            MAX_TARBALL_BYTES / (1024 * 1024)
        ));
    }

    let staging = cache_base.join(format!("_staging_{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&staging)
        .map_err(|e| format!("could not create staging dir: {e}"))?;

    if let Err(e) = extract_tar_gz_safely(&bytes, &staging) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }

    let mut blueprint_dir = staging.clone();
    for seg in subdir_parts {
        blueprint_dir = blueprint_dir.join(seg);
    }

    let manifest_path = match find_manifest_file(&blueprint_dir) {
        Ok(p) => p,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(e);
        }
    };
    let raw = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("could not read {}: {e}", manifest_path.display()))?;
    let expanded =
        expand_env_vars(&raw, |k| std::env::var(k).ok()).map_err(|e| e.to_string())?;
    let manifest = parse_manifest(&expanded).map_err(|e| e.to_string())?;

    // Move staged blueprint into deterministic `<cache_base>/<blueprint_id>` directory.
    let final_dir = cache_base.join(&manifest.blueprint.id);
    if final_dir.exists() {
        let _ = std::fs::remove_dir_all(&final_dir);
    }
    if let Some(parent) = final_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&staging, &final_dir)
        .map_err(|e| format!("failed to install blueprint into {}: {e}", final_dir.display()))?;

    let mut final_blueprint_dir = final_dir;
    for seg in subdir_parts {
        final_blueprint_dir = final_blueprint_dir.join(seg);
    }
    let canon_root = std::fs::canonicalize(&final_blueprint_dir).unwrap_or(final_blueprint_dir);
    let _ = find_manifest_file(&canon_root)?;
    let resolved_site_dir = resolve_site_dir(&canon_root, &manifest)?;

    Ok(LoadedBlueprint {
        raw_manifest: expanded,
        manifest,
        resolved_site_dir,
        source: format!("github:{spec}"),
        is_remote: true,
    })
}

fn extract_tar_gz_safely(gz_bytes: &[u8], dest: &Path) -> Result<(), String> {
    let decoder = GzDecoder::new(gz_bytes);
    let mut archive = Archive::new(decoder);
    let mut file_count = 0usize;
    let mut total_written = 0u64;

    let entries = archive
        .entries()
        .map_err(|e| format!("invalid tar.gz archive: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("corrupt tar entry: {e}"))?;
        let entry_type = entry.header().entry_type();
        // Reject symlinks, hardlinks, device nodes, and FIFOs.
        if !(entry_type.is_file() || entry_type.is_dir()) {
            continue;
        }
        let raw_path = entry
            .path()
            .map_err(|e| format!("invalid tar entry path: {e}"))?
            .into_owned();
        // Strip GitHub's single top-level `<repo>-<sha>/` wrapper component.
        let mut comps = raw_path.components();
        let _ = comps.next();
        let mut rel = PathBuf::new();
        for c in comps {
            match c {
                Component::Normal(s) => rel.push(s),
                Component::CurDir => {}
                _ => return Err(format!("unsafe path in tar archive: {}", raw_path.display())),
            }
        }
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out_path = dest.join(&rel);
        if entry_type.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
            continue;
        }
        file_count += 1;
        if file_count > MAX_BLUEPRINT_FILES {
            return Err(format!("blueprint archive exceeds {MAX_BLUEPRINT_FILES} file limit"));
        }
        if let Some(p) = out_path.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut out_file = std::fs::File::create(&out_path).map_err(|e| e.to_string())?;
        let mut limited = entry.take(MAX_TARBALL_BYTES + 1);
        let n = io::copy(&mut limited, &mut out_file).map_err(|e| e.to_string())?;
        total_written = total_written.saturating_add(n);
        if total_written > MAX_TARBALL_BYTES {
            return Err("uncompressed blueprint exceeds size limit".into());
        }
    }
    Ok(())
}

/// Renders a human-readable plan, conflicts, and security summary to stdout.
pub fn print_plan(plan: &BlueprintPlan) {
    let ver = if plan.version.is_empty() {
        String::new()
    } else {
        format!(" (v{})", plan.version)
    };
    println!("Plan for blueprint \"{}\" [{}]{ver}:", plan.blueprint_name, plan.blueprint_id);
    if plan.items.is_empty() {
        println!("  (no resources declared)");
    }
    for item in &plan.items {
        let sym = match item.action {
            PlanAction::Create => "+",
            PlanAction::Update => "~",
            PlanAction::Unchanged | PlanAction::Skip => "=",
            PlanAction::Retained => "!",
            PlanAction::Prune => "-",
        };
        println!("  {sym} {:34} {}", item.resource, item.detail);
    }

    if !plan.external_webhooks.is_empty() {
        println!("\nExternal webhook URLs declared:");
        for url in &plan.external_webhooks {
            println!("  ! {url}");
        }
    }

    if !plan.security_warnings.is_empty() {
        println!("\nSecurity warnings:");
        for w in &plan.security_warnings {
            println!("  ! [{}] {}", w.resource, w.message);
        }
    }

    if !plan.conflicts.is_empty() {
        println!("\nConflicts ({}):", plan.conflicts.len());
        for c in &plan.conflicts {
            println!("  x [{}] {}", c.resource, c.message);
            println!("      -> {}", c.resolution);
        }
    }
}

pub fn print_minted_credentials(creds: &[MintedCredential]) {
    if creds.is_empty() {
        return;
    }
    println!("\nMinted credentials (shown once — save securely):");
    for c in creds {
        let env_hint = if c.kind == "worker" {
            "HOMESTEAD_WORKER_TOKEN"
        } else {
            "HOMESTEAD_TOKEN"
        };
        println!("  {} ({}): {}={}", c.path, c.kind, env_hint, c.token);
    }
}

pub fn confirm_prompt(prompt: &str) -> bool {
    print!("{prompt} [y/N] ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

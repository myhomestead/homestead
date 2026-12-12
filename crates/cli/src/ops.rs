//! Household, server, backup, invite, MCP, and data operations for the
//! `homestead` CLI.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use base64::Engine;
use homestead_core::app::Manifest;
use qrcode::{Color, QrCode};
use serde_json::{json, Value};

use crate::{agents_md, Client, Result};

/// Default Homestead workspace directory (`~/homestead`), overrideable with
/// `HOMESTEAD_DIR`. Data lives in `<workspace>/data` and live apps in `<workspace>/apps`.
pub fn default_workspace_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("HOMESTEAD_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("homestead")
}

/// Default data directory (`~/homestead/data`), overrideable with `HOMESTEAD_DATA_DIR`.
pub fn default_data_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("HOMESTEAD_DATA_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    default_workspace_dir().join("data")
}

/// Returns `<cwd>/apps` when `cwd` is a Homestead workspace root (has an
/// `apps/` directory alongside `.homestead/`, `data/`, or `.mcp.json`), so
/// `homestead new <id>` and `homestead pull <id>` place apps directly inside
/// `~/homestead/apps/<id>` for automatic discovery. Otherwise returns `cwd`.
pub fn resolve_app_scaffold_parent(cwd: &Path) -> PathBuf {
    let apps = cwd.join("apps");
    if apps.is_dir()
        && (cwd.join(".homestead").is_dir()
            || cwd.join("data").is_dir()
            || cwd.join(".mcp.json").is_file())
    {
        apps
    } else {
        cwd.to_path_buf()
    }
}

/// Locates the `homestead-hub` executable:
/// 1. `HOMESTEAD_HUB_BIN` environment override
/// 2. Sibling of the currently running `homestead` executable
/// 3. `./target/debug/homestead-hub` or `./target/release/homestead-hub`
/// 4. `homestead-hub` on `$PATH`
pub fn locate_hub_binary() -> Result<PathBuf> {
    if let Ok(env_bin) = std::env::var("HOMESTEAD_HUB_BIN") {
        let p = PathBuf::from(env_bin.trim());
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(if cfg!(windows) {
                "homestead-hub.exe"
            } else {
                "homestead-hub"
            });
            if sibling.is_file() {
                return Ok(sibling);
            }
        }
    }
    for rel in ["target/debug/homestead-hub", "target/release/homestead-hub"] {
        let p = PathBuf::from(rel);
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        let name = if cfg!(windows) {
            "homestead-hub.exe"
        } else {
            "homestead-hub"
        };
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(name);
            if cand.is_file() {
                return Ok(cand);
            }
        }
    }
    Err(
        "could not find `homestead-hub`; build it with `cargo build -p homestead-hub` or set HOMESTEAD_HUB_BIN"
            .to_string(),
    )
}

/// Percent-encodes a single URL query parameter value.
pub fn encode_query_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Normalizes a display name into a valid AEP-122 person id (lowercase, starts with a letter).
pub fn slug_id(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    let mut s = if trimmed.is_empty() {
        "person".to_string()
    } else if !trimmed.as_bytes()[0].is_ascii_alphabetic() {
        format!("p-{trimmed}")
    } else {
        trimmed
    };
    s.truncate(63);
    s.trim_end_matches('-').to_string()
}

/// Renders a compact, scannable Unicode half-block QR code for terminal output.
pub fn render_terminal_qr(text: &str) -> Result<String> {
    let code = QrCode::new(text.as_bytes()).map_err(|e| format!("QR encode failed: {e}"))?;
    let w = code.width();
    let quiet = 1usize;
    let total = w + quiet * 2;
    let is_dark = |x: usize, y: usize| -> bool {
        if x < quiet || y < quiet || x >= quiet + w || y >= quiet + w {
            false
        } else {
            code[(x - quiet, y - quiet)] == Color::Dark
        }
    };
    let mut out = String::new();
    let mut y = 0;
    while y < total {
        for x in 0..total {
            let top = is_dark(x, y);
            let bottom = if y + 1 < total {
                is_dark(x, y + 1)
            } else {
                false
            };
            // Light background / dark modules using inverted half blocks for dark terminals
            let ch = match (top, bottom) {
                (true, true) => ' ',
                (true, false) => '▄',
                (false, true) => '▀',
                (false, false) => '█',
            };
            out.push(ch);
        }
        out.push('\n');
        y += 2;
    }
    Ok(out)
}

/// Fetches a concise status snapshot from the connected Homestead.
pub fn status_snapshot(client: &Client) -> Result<Value> {
    let homestead = client.call("GET", "v1/homestead", None)?;
    let stats = client.call("GET", "v1/homestead/stats", None).unwrap_or(Value::Null);
    let front_door = client
        .call("GET", "v1/homestead/front-door", None)
        .unwrap_or(Value::Null);
    let backups = client
        .call("GET", "v1/backups", None)
        .unwrap_or(Value::Null);
    Ok(json!({
        "hub": client.base,
        "homestead": homestead,
        "stats": stats,
        "front_door": front_door,
        "backups": backups,
    }))
}

/// Pulls an installed app from the hub (or a built-in example when
/// `from_registry` is true or the app isn't installed) into `target_dir` so
/// the developer can edit and test it locally with `homestead dev`.
pub fn pull_app(
    client: Option<&Client>,
    app_id: &str,
    target_dir: &Path,
    from_registry: bool,
) -> Result<(PathBuf, String)> {
    homestead_core::ids::validate(app_id).map_err(|e| e.to_string())?;
    if target_dir.exists() {
        let mut entries = std::fs::read_dir(target_dir).map_err(|e| e.to_string())?;
        if entries.next().is_some() {
            return Err(format!("{} already exists and is not empty", target_dir.display()));
        }
    }

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut source_label = String::new();

    if !from_registry {
        if let Some(c) = client {
            if let Ok(resp) = c.call("GET", &format!("v1/apps/{app_id}:bundle"), None) {
                if let Some(map) = resp["files"].as_object() {
                    for (rel, b64) in map {
                        let s = b64
                            .as_str()
                            .ok_or_else(|| format!("invalid file entry for {rel}"))?;
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(s)
                            .map_err(|e| format!("bad base64 for {rel}: {e}"))?;
                        files.insert(rel.clone(), bytes);
                    }
                    source_label = format!("installed app on {}", c.base);
                }
            }
        }
    }

    if files.is_empty() {
        for (app, rel, content) in homestead_core::examples::EXAMPLES {
            if *app == app_id {
                files.insert((*rel).to_string(), content.as_bytes().to_vec());
            }
        }
        if !files.is_empty() {
            source_label = "built-in starter registry".to_string();
        }
    }

    if files.is_empty() {
        return Err(format!(
            "app \"{app_id}\" was not found on your Homestead or in the built-in starter apps"
        ));
    }

    let manifest_bytes = files
        .get("manifest.json")
        .ok_or_else(|| "pulled bundle is missing manifest.json".to_string())?;
    let manifest = Manifest::parse(manifest_bytes).map_err(|e| e.to_string())?;

    std::fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
    for (rel, bytes) in &files {
        let dest = target_dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&dest, bytes).map_err(|e| e.to_string())?;
    }
    std::fs::write(
        target_dir.join(".gitignore"),
        ".homestead-dev.json\n.homestead/\n",
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        target_dir.join("AGENTS.md"),
        agents_md(&manifest.id, &manifest.display_name),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(target_dir.join("CLAUDE.md"), "@AGENTS.md\n").map_err(|e| e.to_string())?;

    Ok((target_dir.to_path_buf(), source_label))
}

/// Lists installed apps and registry entries.
pub fn list_apps(client: &Client) -> Result<(Vec<Value>, Vec<Value>)> {
    let installed = client
        .call("GET", "v1/apps", None)?
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let registry = client
        .call("GET", "v1/registry", None)
        .ok()
        .and_then(|v| v.get("apps").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    Ok((installed, registry))
}

/// Installs an app from the hub's registry by ID.
pub fn install_registry_app(client: &Client, app_id: &str) -> Result<Value> {
    client.call(
        "POST",
        &format!("v1/registry/{app_id}:install"),
        Some(&json!({})),
    )
}

/// Uninstalls an installed app by ID.
pub fn uninstall_app(client: &Client, app_id: &str, delete_data: bool) -> Result<Value> {
    client.call(
        "POST",
        &format!("v1/apps/{app_id}:uninstall"),
        Some(&json!({ "data": if delete_data { "delete" } else { "keep" } })),
    )
}

/// Reverts an app's writes since `since` (RFC 3339 timestamp; defaults to 24h ago).
pub fn undo_app_changes(client: &Client, app_id: &str, since: Option<&str>) -> Result<Value> {
    let since_ts = match since {
        Some(s) => s.to_string(),
        None => homestead_core::timefmt::after(-24 * 3600),
    };
    client.call(
        "POST",
        &format!("v1/apps/{app_id}:undoChanges"),
        Some(&json!({ "since": since_ts })),
    )
}

/// Finds or creates a person by display name and mints a fresh invite link.
pub fn invite_person(
    client: &Client,
    display_name: &str,
    role: &str,
    max_devices: u32,
) -> Result<Value> {
    let id = slug_id(display_name);
    let person_path = format!("people/{id}");
    if client.call("GET", &format!("v1/{person_path}"), None).is_err() {
        client.call(
            "POST",
            &format!("v1/people?id={id}"),
            Some(&json!({
                "display_name": display_name,
                "role": role,
            })),
        )?;
    }
    client.call(
        "POST",
        "v1/invites",
        Some(&json!({
            "person": person_path,
            "max_devices": max_devices.clamp(1, 10),
        })),
    )
}

/// Global FTS5 search across household collections.
pub fn search_records(
    client: &Client,
    query: &str,
    collection: Option<&str>,
    limit: usize,
) -> Result<Value> {
    let mut path = format!(
        "v1/search?q={}&max_page_size={limit}",
        encode_query_value(query)
    );
    if let Some(c) = collection {
        path.push_str("&collection=");
        path.push_str(&encode_query_value(c));
    }
    client.call("GET", &path, None)
}

/// Lists records in a single collection with optional CEL filter and order_by.
pub fn query_collection(
    client: &Client,
    collection: &str,
    filter: Option<&str>,
    order_by: Option<&str>,
    limit: usize,
) -> Result<Value> {
    let mut path = format!("v1/{collection}?max_page_size={limit}");
    if let Some(f) = filter {
        path.push_str("&filter=");
        path.push_str(&encode_query_value(f));
    }
    if let Some(o) = order_by {
        path.push_str("&order_by=");
        path.push_str(&encode_query_value(o));
    }
    client.call("GET", &path, None)
}

/// Lists all dynamic collections registered on the Homestead.
pub fn list_collections(client: &Client) -> Result<Value> {
    client.call("GET", "v1/types", None)
}

/// Triggers an immediate encrypted backup.
pub fn run_backup(client: &Client) -> Result<Value> {
    client.call("POST", "v1/homestead:backup", Some(&json!({})))
}

/// Lists backup snapshots and repository stats.
pub fn list_backups(client: &Client) -> Result<Value> {
    client.call("GET", "v1/backups", None)
}

/// Verifies the latest encrypted backup (full decrypt + integrity check if `recovery_key` is provided).
pub fn verify_backup(client: &Client, recovery_key: Option<&str>) -> Result<Value> {
    let body = match recovery_key {
        Some(k) => json!({ "recovery_key": k }),
        None => json!({}),
    };
    client.call("POST", "v1/homestead:verifyBackup", Some(&body))
}

#[cfg(test)]
mod tests {
    use super::resolve_app_scaffold_parent;

    #[test]
    fn resolve_app_scaffold_parent_uses_apps_inside_workspace_root() {
        let base = std::env::temp_dir().join(format!(
            "homestead-cli-scaffold-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let plain = base.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(resolve_app_scaffold_parent(&plain), plain);

        let ws = base.join("homestead");
        std::fs::create_dir_all(ws.join("apps")).unwrap();
        std::fs::create_dir_all(ws.join("data")).unwrap();
        assert_eq!(resolve_app_scaffold_parent(&ws), ws.join("apps"));

        let _ = std::fs::remove_dir_all(&base);
    }
}

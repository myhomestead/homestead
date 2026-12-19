//! Homestead private software app platform.
//!
//! Embeds [`homebase_server`] with the `apps` feature enabled (OXC zero-build
//! TSX compilation, QuickJS zero-network handlers, preview sandboxes, App
//! Registry, Guest Surfaces, and MCP App Builder tools).

use std::io::Write;
use std::path::{Path, PathBuf};

pub use homebase_server::*;

/// Options for running Homestead in-process (`homestead serve` / `homestead up`).
#[derive(Debug, Clone)]
pub struct ServeOptions {
    pub db: String,
    pub workspace_dir: Option<PathBuf>,
    pub listen: String,
    pub origin: String,
}

/// Starts Homestead in-process and waits for Ctrl-C.
pub async fn run_server(opts: ServeOptions) -> Result<(), String> {
    if let Some(ws) = &opts.workspace_dir {
        let legacy = homestead_core::app_disk::detect_legacy_locations(ws, Path::new(&opts.db));
        if !legacy.is_empty() {
            eprintln!(
                "Note: Starting a fresh Homestead in {} while older Homestead files were found:",
                ws.display()
            );
            if let Some(old_db) = &legacy.legacy_db {
                eprintln!("  • Previous database: {}", old_db.display());
                eprintln!(
                    "    To keep using it, move homestead.db* into {} (or pass --db \"{}\").",
                    ws.join("data").display(),
                    old_db.display()
                );
            }
            if let Some(old_apps) = &legacy.legacy_apps_dir {
                eprintln!("  • Previous apps folder: {}", old_apps.display());
            }
        }
    }

    let listener = tokio::net::TcpListener::bind(&opts.listen)
        .await
        .map_err(|e| format!("could not listen on {}: {e}", opts.listen))?;
    let running = homebase_server::serve::start_with_apps_dir(
        &opts.db,
        listener,
        &opts.origin,
        opts.workspace_dir,
    )
    .await?;

    println!(
        "Homestead serving {} at http://{}/v1 (origin {})",
        opts.db, running.addr, running.origin
    );
    println!("Workspace: {}", running.workspace_dir.display());
    println!("Apps:      {}", running.apps_dir.display());
    if let Some(lan) = &running.lan_origin {
        println!("Home Wi-Fi: {lan}/");
    }
    match &running.setup_code {
        Some(code) => {
            println!("Not set up yet. Setup code: {code}");
            println!("To set it up, open {}/#setup={code}", running.origin);
        }
        None => println!("Console: {}/", running.origin),
    }
    let _ = std::io::stdout().flush();

    let _ = tokio::signal::ctrl_c().await;
    Ok(())
}

/// Restores a backup folder or `.hsbackup` file into `db` using `HOMESTEAD_RECOVERY_KEY`
/// or an interactive prompt.
pub fn restore_backup(
    db: &str,
    workspace_dir: Option<PathBuf>,
    from_path: &Path,
) -> Result<(), String> {
    if Path::new(db).exists() {
        return Err(format!(
            "{db} already exists; restore into a new database"
        ));
    }
    let key = match std::env::var("HOMESTEAD_RECOVERY_KEY") {
        Ok(k) if !k.trim().is_empty() => k,
        _ => {
            eprint!("Recovery key: ");
            let _ = std::io::stderr().flush();
            let mut line = String::new();
            std::io::stdin()
                .read_line(&mut line)
                .map_err(|e| format!("could not read key: {e}"))?;
            line
        }
    };
    if !from_path.exists() {
        return Err(format!("can't open {}: path not found", from_path.display()));
    }
    let open = match workspace_dir {
        Some(dir) => homestead_core::Store::open_with_apps_dir(db, dir),
        None => homestead_core::Store::open(db),
    };
    match open.and_then(|s| s.restore_backup_from_path(from_path, None, key.trim())) {
        Ok(info) => {
            println!(
                "Restored {} from {} ({} files). Start your Homestead with `homestead up`.",
                info.homestead.as_deref().unwrap_or("your Homestead"),
                info.create_time,
                info.files
            );
            Ok(())
        }
        Err(e) => {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{db}{suffix}"));
            }
            let _ = std::fs::remove_dir_all(format!("{db}.files"));
            Err(format!("restore failed: {e}"))
        }
    }
}

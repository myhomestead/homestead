//! `homestead-hub`: runs a household's Homestead on this computer.
//!
//! Usage: `homestead-hub [--dir <path>] [--db <path>] [--apps-dir <dir>] [--listen <addr>] [--origin <url>]`
//! Defaults: `~/homestead` workspace (`~/homestead/data/homestead.db` and
//! `~/homestead/apps/`), `127.0.0.1:8787`, and `http://localhost:8787`.
//!
//! `homestead-hub [--dir <path>] [--db <path>] --restore <backup>` brings a
//! Homestead back from a backup into a new database, then exits. It reads the
//! recovery key from `HOMESTEAD_RECOVERY_KEY` or asks for it.

#[tokio::main]
async fn main() {
    let mut workspace_dir: Option<std::path::PathBuf> = std::env::var_os("HOMESTEAD_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from);
    let mut db_override: Option<String> = None;
    let mut apps_dir_override: Option<std::path::PathBuf> = std::env::var_os("HOMESTEAD_APPS_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from);
    let mut listen = String::from("127.0.0.1:8787");
    let mut origin = String::from("http://localhost:8787");
    let mut restore_from: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next().unwrap_or_else(|| {
                eprintln!("{name} needs a value");
                std::process::exit(2)
            })
        };
        match arg.as_str() {
            "--dir" => workspace_dir = Some(std::path::PathBuf::from(value("--dir"))),
            "--db" => db_override = Some(value("--db")),
            "--apps-dir" => apps_dir_override = Some(std::path::PathBuf::from(value("--apps-dir"))),
            "--listen" => listen = value("--listen"),
            "--origin" => origin = value("--origin"),
            "--restore" => restore_from = Some(value("--restore")),
            "-h" | "--help" => {
                println!(
                    "homestead-hub [--dir <path>] [--db <path>] [--apps-dir <dir>] [--listen <addr>] [--origin <url>]"
                );
                println!("homestead-hub [--dir <path>] [--db <path>] --restore <backup>");
                return;
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }

    let resolved_workspace = workspace_dir
        .or(apps_dir_override)
        .or_else(homestead_core::app_disk::default_workspace_dir);

    let db = match db_override {
        Some(p) => p,
        None => match &resolved_workspace {
            Some(ws) => {
                let data_dir = ws.join("data");
                if let Err(e) = std::fs::create_dir_all(&data_dir) {
                    eprintln!("could not create {}: {e}", data_dir.display());
                    std::process::exit(1);
                }
                data_dir.join("homestead.db").to_string_lossy().into_owned()
            }
            None => String::from("homestead.db"),
        },
    };

    if let Some(from) = restore_from {
        std::process::exit(restore(&db, &from, resolved_workspace));
    }

    if let Some(ws) = &resolved_workspace {
        let legacy = homestead_core::app_disk::detect_legacy_locations(ws, std::path::Path::new(&db));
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
                eprintln!(
                    "    Move your app folders into {} if you want to keep local edits.",
                    ws.join("apps").display()
                );
            }
        }
    }

    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .unwrap_or_else(|e| {
            eprintln!("could not listen on {listen}: {e}");
            std::process::exit(1);
        });
    let running =
        homestead_hub::serve::start_with_apps_dir(&db, listener, &origin, resolved_workspace)
            .await
            .unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(1);
            });
    println!(
        "Homestead hub serving {db} at http://{}/v1 (origin {origin})",
        running.addr
    );
    println!("Workspace: {}", running.workspace_dir.display());
    println!("Apps:      {}", running.apps_dir.display());
    if let Some(lan) = &running.lan_origin {
        println!("Home Wi-Fi: {lan}/");
    }
    match &running.setup_code {
        Some(code) => {
            println!("Not set up yet. Setup code: {code}");
            println!("To set it up, open {origin}/#setup={code}");
        }
        None => println!("Console: {origin}/"),
    }
    let _ = tokio::signal::ctrl_c().await;
}

fn restore(db: &str, from: &str, default_workspace: Option<std::path::PathBuf>) -> i32 {
    if std::path::Path::new(db).exists() {
        eprintln!("{db} already exists; restore into a new database");
        return 1;
    }
    let key = match std::env::var("HOMESTEAD_RECOVERY_KEY") {
        Ok(k) => k,
        Err(_) => {
            eprint!("Recovery key: ");
            let mut line = String::new();
            if std::io::stdin().read_line(&mut line).is_err() {
                return 1;
            }
            line
        }
    };
    let from_path = std::path::Path::new(from);
    if !from_path.exists() {
        eprintln!("can't open {from}: path not found");
        return 1;
    }
    let open = match default_workspace {
        Some(dir) => homestead_core::Store::open_with_apps_dir(db, dir),
        None => homestead_core::Store::open(db),
    };
    let result = open.and_then(|s| s.restore_backup_from_path(from_path, None, key.trim()));
    match result {
        Ok(info) => {
            println!(
                "Restored {} from {} ({} files). Start the hub with `homestead up`.",
                info.homestead.as_deref().unwrap_or("your Homestead"),
                info.create_time,
                info.files
            );
            0
        }
        Err(e) => {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{db}{suffix}"));
            }
            let _ = std::fs::remove_dir_all(format!("{db}.files"));
            eprintln!("restore failed: {e}");
            1
        }
    }
}

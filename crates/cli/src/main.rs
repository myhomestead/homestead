use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use homestead_cli::ops;
use homestead_cli::*;
use serde_json::Value;

const HELP: &str = "homestead: your personal backend & sandboxed household app platform

Server & household:
  homestead serve [--dir <path>] [--db <path>] [--apps-dir <dir>] [--listen <addr>] [--origin <url>] [--port <n>] [--restore <path>] [--open]
  homestead up [--dir <path>] [--db <path>] [--apps-dir <dir>] [--listen <addr>] [--origin <url>] [--port <n>] [--open]
  homestead status [--json]
  homestead open [app-id]
  homestead apps [list | install <id> | uninstall <id> [--delete-data] | undo <id> [--since <iso>]]
  homestead invite <name> [--role member|guest|admin] [--devices <n>]
  homestead mcp
  homestead backup [now | list | verify [--recovery-key <key>]]
  homestead restore <backup-path> [--dir <path>] [--db <path>] [--apps-dir <dir>]

Data:
  homestead collections [--json]
  homestead search <query> [--collection <name>] [--limit <n>] [--json]
  homestead query <collection> [--filter <cel>] [--order-by <field>] [--limit <n>] [--json]
  homestead typegen [--out <file>]
  homestead openapi [--out <file>]

Building & remixing apps:
  homestead login --hub <url> [--token <token>]
  homestead new <id> [--template react] [--from documents | grocery-list | people | receipts | recipes]
  homestead pull <app-id> [dir] [--from-registry]
  homestead validate [dir]
  homestead dev [dir] [--once]
  homestead run <handler> [dir] [--input <json>]
  homestead deploy [dir] [--yes]
  homestead publish [dir] --github <owner/repo> --commit <sha> [--category <cat>] [--author <author>] [--summary <summary>] [--path <rel_path>] [--out <file>]
  homestead registry validate [--registry <dir>]
  homestead registry build-index [--registry <dir>]
";

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("homestead: {msg}");
    std::process::exit(1)
}

/// Best effort; the address is printed too.
fn open_browser(url: &str) {
    let cmd = if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(windows) {
        ("cmd", vec!["/C", "start", "", url])
    } else {
        ("xdg-open", vec![url])
    };
    let _ = std::process::Command::new(cmd.0)
        .args(cmd.1)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

fn client() -> Client {
    Client::from_config(load_config().unwrap_or_else(|e| fail(e)))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let has = |name: &str| args.iter().any(|a| a == name);
    let positional: Vec<&String> = {
        let mut out = Vec::new();
        let mut skip = false;
        for a in &args {
            if skip {
                skip = false;
                continue;
            }
            if matches!(
                a.as_str(),
                "--hub"
                    | "--token"
                    | "--input"
                    | "--from"
                    | "--template"
                    | "--registry"
                    | "--github"
                    | "--commit"
                    | "--category"
                    | "--author"
                    | "--summary"
                    | "--path"
                    | "--out"
                    | "--dir"
                    | "--db"
                    | "--apps-dir"
                    | "--listen"
                    | "--origin"
                    | "--port"
                    | "--restore"
                    | "--role"
                    | "--devices"
                    | "--since"
                    | "--recovery-key"
                    | "--collection"
                    | "--filter"
                    | "--order-by"
                    | "--limit"
            ) {
                skip = true;
                continue;
            }
            if !a.starts_with('-') {
                out.push(a);
            }
        }
        out
    };
    let dir = |i: usize| {
        positional
            .get(i)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    };

    if has("-h") || has("--help") {
        print!("{HELP}");
        return;
    }

    match positional.first().map(|s| s.as_str()) {
        Some("serve" | "up") => {
            let port: u16 = flag("--port")
                .map(|p| p.parse::<u16>().unwrap_or_else(|_| fail("invalid --port")))
                .unwrap_or(8787);
            let listen = flag("--listen").unwrap_or_else(|| format!("0.0.0.0:{port}"));
            let origin = flag("--origin").unwrap_or_else(|| format!("http://localhost:{port}"));
            let workspace_override = flag("--dir")
                .or_else(|| flag("--apps-dir"))
                .or_else(|| {
                    std::env::var("HOMESTEAD_DIR")
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                })
                .or_else(|| {
                    std::env::var("HOMESTEAD_APPS_DIR")
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                })
                .map(PathBuf::from);
            let resolved_workspace = workspace_override
                .or_else(homestead_core::app_disk::default_workspace_dir)
                .or_else(|| Some(ops::default_workspace_dir()));
            let db_path = match flag("--db") {
                Some(p) => PathBuf::from(p),
                None => {
                    let ws = resolved_workspace
                        .clone()
                        .unwrap_or_else(ops::default_workspace_dir);
                    let data_dir = ws.join("data");
                    if let Err(e) = std::fs::create_dir_all(&data_dir) {
                        fail(format!("could not create {}: {e}", data_dir.display()));
                    }
                    data_dir.join("homestead.db")
                }
            };
            if let Some(restore_path) = flag("--restore") {
                if let Err(e) = homestead_apps::restore_backup(
                    &db_path.to_string_lossy(),
                    resolved_workspace,
                    std::path::Path::new(&restore_path),
                ) {
                    fail(e);
                }
                return;
            }
            if has("--open") {
                let open_url = format!("{}/", origin.trim_end_matches('/'));
                std::thread::spawn(move || {
                    for _ in 0..30 {
                        std::thread::sleep(Duration::from_millis(200));
                        if ureq::get(&format!("{open_url}v1/homestead")).call().is_ok() {
                            open_browser(&open_url);
                            break;
                        }
                    }
                });
            }
            let rt = tokio::runtime::Runtime::new()
                .unwrap_or_else(|e| fail(format!("could not start runtime: {e}")));
            if let Err(e) = rt.block_on(homestead_apps::run_server(homestead_apps::ServeOptions {
                db: db_path.to_string_lossy().into_owned(),
                workspace_dir: resolved_workspace,
                listen,
                origin,
            })) {
                fail(e);
            }
        }
        Some("restore") => {
            let backup_path = positional
                .get(1)
                .unwrap_or_else(|| fail("restore needs <backup-path> (folder or .hsbackup file)"));
            let resolved_workspace = flag("--dir")
                .or_else(|| flag("--apps-dir"))
                .map(PathBuf::from)
                .or_else(|| Some(ops::default_workspace_dir()));
            let db_path = match flag("--db") {
                Some(p) => PathBuf::from(p),
                None => {
                    let ws = resolved_workspace
                        .clone()
                        .unwrap_or_else(ops::default_workspace_dir);
                    let data_dir = ws.join("data");
                    if let Err(e) = std::fs::create_dir_all(&data_dir) {
                        fail(format!("could not create {}: {e}", data_dir.display()));
                    }
                    data_dir.join("homestead.db")
                }
            };
            if let Err(e) = homestead_apps::restore_backup(
                &db_path.to_string_lossy(),
                resolved_workspace,
                std::path::Path::new(backup_path),
            ) {
                fail(e);
            }
        }
        Some("status") => {
            let c = client();
            let snap = ops::status_snapshot(&c).unwrap_or_else(|e| fail(e));
            if has("--json") {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&snap).unwrap_or_default()
                );
                return;
            }
            let hs = &snap["homestead"];
            let stats = &snap["stats"];
            let fd = &snap["front_door"];
            let name = hs["display_name"].as_str().unwrap_or("Your Homestead");
            let remote = hs["remote_access"].as_str().unwrap_or("local");
            let origin = fd["active_origin"]
                .as_str()
                .or_else(|| hs["origin"].as_str())
                .unwrap_or(&c.base);
            println!("{name}");
            println!("  Address: {origin}");
            println!("  Remote:  {remote}");
            if let Some(lan) = hs["lan_origin"].as_str() {
                println!("  Wi-Fi:   {lan}");
            }
            println!(
                "  Apps:    {} · Files: {}",
                stats["apps"].as_u64().unwrap_or(0),
                stats["files"].as_u64().unwrap_or(0)
            );
            if let Some(colls) = stats["collections"].as_object() {
                let mut pairs: Vec<String> = colls
                    .iter()
                    .map(|(k, v)| format!("{k}: {}", v.as_u64().unwrap_or(0)))
                    .collect();
                pairs.sort();
                println!("  Data:    {}", pairs.join(", "));
            }
            if let Some(snaps) = snap["backups"]["results"].as_array() {
                if let Some(latest) = snaps.first() {
                    println!(
                        "  Backup:  {} ({} total)",
                        latest["create_time"].as_str().unwrap_or("?"),
                        snaps.len()
                    );
                } else {
                    println!("  Backup:  none yet (run `homestead backup`)");
                }
            }
        }
        Some("open") => {
            let cfg = load_config().unwrap_or_else(|e| fail(e));
            let target = if let Some(app_id) = positional.get(1) {
                let c = Client::from_config(cfg);
                let app = c
                    .call("GET", &format!("v1/apps/{app_id}"), None)
                    .unwrap_or_else(|e| fail(e));
                app["url"]
                    .as_str()
                    .unwrap_or_else(|| fail(format!("app \"{app_id}\" has no web pages")))
                    .to_string()
            } else {
                format!("{}/", cfg.hub.trim_end_matches('/'))
            };
            println!("Opening {target}");
            open_browser(&target);
        }
        Some("mcp") => {
            let hub = flag("--hub")
                .or_else(|| load_config().ok().map(|c| c.hub))
                .unwrap_or_else(|| "http://localhost:8787".to_string());
            let mcp_url = format!("{}/mcp", hub.trim_end_matches('/'));
            println!("Homestead MCP Server: {mcp_url}\n");
            println!("Claude Code:");
            println!("  claude mcp add --transport http homestead {mcp_url}\n");
            println!("Cursor / Claude Desktop (MCP JSON):");
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "mcpServers": {
                        "homestead": {
                            "type": "http",
                            "url": mcp_url
                        }
                    }
                }))
                .unwrap_or_default()
            );
        }
        Some("login") => {
            let Some(hub) = flag("--hub").or_else(|| load_config().ok().map(|c| c.hub)) else {
                fail("login needs --hub, your Homestead's address (e.g. http://localhost:8787)");
            };
            let config = match flag("--token") {
                Some(token) => Config {
                    hub,
                    token,
                    ..Config::default()
                },
                None => homestead_cli::oauth::login(&hub, |url| {
                    println!("Approve signing in at your Homestead:\n\n  {url}\n");
                    open_browser(url);
                    println!("Waiting for you to approve…");
                })
                .unwrap_or_else(|e| fail(e)),
            };
            let c = Client::new(&config.hub, &config.token);
            let me = c
                .call("GET", "v1/sessions/current", None)
                .unwrap_or_else(|e| fail(e));
            let path = save_config(&config).unwrap_or_else(|e| fail(e));
            println!(
                "Signed in as {} (saved to {})",
                me["principal"].as_str().unwrap_or("?"),
                path.display()
            );
        }
        Some("apps") => {
            let c = client();
            match positional.get(1).map(|s| s.as_str()) {
                None | Some("list") => {
                    let (installed, registry) = ops::list_apps(&c).unwrap_or_else(|e| fail(e));
                    println!("Installed ({}):", installed.len());
                    if installed.is_empty() {
                        println!("  (none)");
                    } else {
                        for a in &installed {
                            println!(
                                "  {:<16} v{:<8} {}",
                                a["id"].as_str().unwrap_or("?"),
                                a["version"].as_str().unwrap_or("?"),
                                a["url"].as_str().unwrap_or("")
                            );
                        }
                    }
                    let available: Vec<&Value> = registry
                        .iter()
                        .filter(|r| r["installed_version"].is_null())
                        .collect();
                    if !available.is_empty() {
                        println!("\nAvailable in Registry ({}):", available.len());
                        for r in available {
                            println!(
                                "  {:<16} v{:<8} {}",
                                r["id"].as_str().unwrap_or("?"),
                                r["version"].as_str().unwrap_or("?"),
                                r["summary"].as_str().unwrap_or("")
                            );
                        }
                        println!("\nInstall one with: homestead apps install <id>");
                    }
                }
                Some("install") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("apps install needs <id> (e.g. documents)"));
                    let app = ops::install_registry_app(&c, id).unwrap_or_else(|e| fail(e));
                    println!(
                        "Installed {} v{}{}",
                        app["display_name"].as_str().unwrap_or(id),
                        app["version"].as_str().unwrap_or("?"),
                        app["url"]
                            .as_str()
                            .map(|u| format!(" → {u}"))
                            .unwrap_or_default()
                    );
                }
                Some("uninstall") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("apps uninstall needs <id>"));
                    let delete_data = has("--delete-data");
                    ops::uninstall_app(&c, id, delete_data).unwrap_or_else(|e| fail(e));
                    println!(
                        "Uninstalled {id} ({}).",
                        if delete_data {
                            "app extensions deleted"
                        } else {
                            "household data kept"
                        }
                    );
                }
                Some("undo") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("apps undo needs <id>"));
                    let since = flag("--since");
                    let res = ops::undo_app_changes(&c, id, since.as_deref())
                        .unwrap_or_else(|e| fail(e));
                    println!(
                        "Reverted changes by {id}: {}",
                        serde_json::to_string_pretty(&res).unwrap_or_default()
                    );
                }
                Some(other) => {
                    fail(format!(
                        "unknown apps subcommand \"{other}\"; try list, install, uninstall, or undo"
                    ));
                }
            }
        }
        Some("invite") => {
            let name = positional
                .get(1)
                .unwrap_or_else(|| fail("invite needs a person's name, e.g. `homestead invite Sam`"));
            let role = flag("--role").unwrap_or_else(|| "member".to_string());
            let devices: u32 = flag("--devices")
                .map(|d| d.parse::<u32>().unwrap_or_else(|_| fail("invalid --devices")))
                .unwrap_or(3);
            let inv = ops::invite_person(&client(), name, &role, devices)
                .unwrap_or_else(|e| fail(e));
            let link = inv["lan_invite_link"]
                .as_str()
                .or_else(|| inv["invite_link"].as_str())
                .unwrap_or("");
            println!("Invite for {name} ({role}, up to {devices} devices):\n");
            println!("  {link}\n");
            if !link.is_empty() {
                if let Ok(qr) = ops::render_terminal_qr(link) {
                    print!("{qr}");
                }
            }
        }
        Some("backup") => {
            let c = client();
            match positional.get(1).map(|s| s.as_str()) {
                None | Some("now") => {
                    let res = ops::run_backup(&c).unwrap_or_else(|e| fail(e));
                    println!(
                        "Backup saved: {} ({} bytes)",
                        res["name"].as_str().unwrap_or("?"),
                        res["size_bytes"].as_u64().unwrap_or(0)
                    );
                }
                Some("list") => {
                    let res = ops::list_backups(&c).unwrap_or_else(|e| fail(e));
                    let snaps = res["results"].as_array().cloned().unwrap_or_default();
                    if snaps.is_empty() {
                        println!("No backups yet. Run `homestead backup` to create one.");
                    } else {
                        for s in snaps {
                            println!(
                                "  {:<34} {:>10} bytes  {}",
                                s["name"].as_str().unwrap_or("?"),
                                s["size_bytes"].as_u64().unwrap_or(0),
                                s["create_time"].as_str().unwrap_or("")
                            );
                        }
                    }
                }
                Some("verify") => {
                    let key = flag("--recovery-key");
                    let res = ops::verify_backup(&c, key.as_deref()).unwrap_or_else(|e| fail(e));
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&res).unwrap_or_default()
                    );
                }
                Some(other) => {
                    fail(format!(
                        "unknown backup subcommand \"{other}\"; try now, list, or verify (or `homestead restore <path>`)"
                    ));
                }
            }
        }
        Some("collections") => {
            let res = ops::list_collections(&client()).unwrap_or_else(|e| fail(e));
            if has("--json") {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&res).unwrap_or_default()
                );
                return;
            }
            for t in res["results"].as_array().into_iter().flatten() {
                println!(
                    "  {:<24} {}",
                    t["name"].as_str().unwrap_or("?"),
                    t["description"].as_str().unwrap_or("")
                );
            }
        }
        Some("typegen") => {
            let dts = client()
                .call_text("GET", "v1/types:typescript")
                .unwrap_or_else(|e| fail(e));
            if let Some(out) = flag("--out") {
                let path = PathBuf::from(&out);
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent).unwrap_or_else(|e| fail(e));
                    }
                }
                std::fs::write(&path, dts).unwrap_or_else(|e| fail(e));
                println!("wrote {}", path.display());
            } else {
                print!("{dts}");
            }
        }
        Some("openapi") => {
            let spec = client()
                .call("GET", "v1/openapi.json", None)
                .unwrap_or_else(|e| fail(e));
            let text = serde_json::to_string_pretty(&spec).unwrap_or_else(|e| fail(e));
            if let Some(out) = flag("--out") {
                let path = PathBuf::from(&out);
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent).unwrap_or_else(|e| fail(e));
                    }
                }
                std::fs::write(&path, format!("{text}\n")).unwrap_or_else(|e| fail(e));
                println!("wrote {}", path.display());
            } else {
                println!("{text}");
            }
        }
        Some("search") => {
            let q = positional
                .get(1)
                .unwrap_or_else(|| fail("search needs a query string"));
            let coll = flag("--collection");
            let limit: usize = flag("--limit")
                .map(|n| n.parse::<usize>().unwrap_or_else(|_| fail("invalid --limit")))
                .unwrap_or(20);
            let res = ops::search_records(&client(), q, coll.as_deref(), limit)
                .unwrap_or_else(|e| fail(e));
            if has("--json") {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&res).unwrap_or_default()
                );
                return;
            }
            let hits = res["results"].as_array().cloned().unwrap_or_default();
            if hits.is_empty() {
                println!("No matches for \"{q}\".");
            } else {
                for h in hits {
                    println!(
                        "  {:<28} {}",
                        h["path"].as_str().unwrap_or("?"),
                        h["title"].as_str().unwrap_or("")
                    );
                    if let Some(snip) = h["snippet"].as_str().filter(|s| !s.is_empty()) {
                        println!("      {snip}");
                    }
                }
            }
        }
        Some("query") => {
            let coll = positional
                .get(1)
                .unwrap_or_else(|| fail("query needs a collection name (see `homestead collections`)"));
            let filter = flag("--filter");
            let order_by = flag("--order-by");
            let limit: usize = flag("--limit")
                .map(|n| n.parse::<usize>().unwrap_or_else(|_| fail("invalid --limit")))
                .unwrap_or(50);
            let res = ops::query_collection(
                &client(),
                coll,
                filter.as_deref(),
                order_by.as_deref(),
                limit,
            )
            .unwrap_or_else(|e| fail(e));
            if has("--json") {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&res).unwrap_or_default()
                );
                return;
            }
            let rows = res["results"].as_array().cloned().unwrap_or_default();
            if rows.is_empty() {
                println!("No records in {coll}.");
            } else {
                for r in rows {
                    let path = r["path"].as_str().unwrap_or("?");
                    let label = r["title"]
                        .as_str()
                        .or_else(|| r["item"].as_str())
                        .or_else(|| r["display_name"].as_str())
                        .or_else(|| r["name"].as_str())
                        .or_else(|| r["merchant"].as_str())
                        .unwrap_or("");
                    println!("  {path:<30} {label}");
                }
            }
        }
        Some("new") => {
            let id = positional
                .get(1)
                .unwrap_or_else(|| fail("new needs an id, like chores"));
            let parent = ops::resolve_app_scaffold_parent(std::path::Path::new("."));
            let root = match (flag("--from"), flag("--template")) {
                (Some(example), _) => new_from_example(&parent, id, &example),
                (None, Some(t)) if t == "react" => new_react_app(&parent, id),
                (None, Some(other)) => {
                    fail(format!("unknown template \"{other}\"; supported: react"))
                }
                (None, None) => new_app(&parent, id),
            }
            .unwrap_or_else(|e| fail(e));
            let rel = root.strip_prefix(".").unwrap_or(&root);
            println!(
                "Made {}. Next: cd {} && homestead dev",
                rel.display(),
                rel.display()
            );
        }
        Some("pull") => {
            let app_id = positional
                .get(1)
                .unwrap_or_else(|| fail("pull needs an app id, e.g. `homestead pull documents`"));
            let target = positional.get(2).map(PathBuf::from).unwrap_or_else(|| {
                let parent = ops::resolve_app_scaffold_parent(std::path::Path::new("."));
                let joined = parent.join(app_id);
                joined
                    .strip_prefix(".")
                    .map(PathBuf::from)
                    .unwrap_or(joined)
            });
            let from_registry = has("--from-registry");
            let c = load_config().ok().map(Client::from_config);
            let (dest, src) = ops::pull_app(c.as_ref(), app_id, &target, from_registry)
                .unwrap_or_else(|e| fail(e));
            println!(
                "Pulled {app_id} from {src} into {}.\nNext: cd {} && homestead dev",
                dest.display(),
                dest.display()
            );
        }
        Some("validate") => {
            let files = read_bundle(&dir(1)).unwrap_or_else(|e| fail(e));
            let summary = validate(&files).unwrap_or_else(|e| fail(e));
            println!("Looks good. It will ask to:");
            for line in summary {
                println!("  • {line}");
            }
        }
        Some("dev") => {
            let d = dir(1);
            let c = client();
            let mut last = newest_change(&d);
            loop {
                match dev_install(&c, &d) {
                    Ok((state, app)) => {
                        let host = c.base.split("://").nth(1).unwrap_or(&c.base);
                        let scheme = c.base.split("://").next().unwrap_or("http");
                        println!(
                            "Installed {} {} in sandbox {}. Preview: {scheme}://{}--{}.apps.{host}/",
                            app["id"].as_str().unwrap_or("?"),
                            app["version"].as_str().unwrap_or("?"),
                            state.sandbox,
                            state.app,
                            state.sandbox
                        );
                    }
                    Err(e) => eprintln!("homestead: {e}"),
                }
                if has("--once") {
                    break;
                }
                println!("Watching for changes (Ctrl-C to stop)…");
                loop {
                    std::thread::sleep(Duration::from_millis(700));
                    let now = newest_change(&d);
                    if now > last {
                        last = now;
                        break;
                    }
                }
            }
        }
        Some("run") => {
            let handler = positional
                .get(1)
                .unwrap_or_else(|| fail("run needs a handler id"));
            let input: Value = flag("--input")
                .map(|s| {
                    serde_json::from_str(&s)
                        .unwrap_or_else(|e| fail(format!("--input isn't JSON: {e}")))
                })
                .unwrap_or(Value::Null);
            let run = dev_run(&client(), &dir(2), handler, input).unwrap_or_else(|e| fail(e));
            for line in run["logs"].as_array().into_iter().flatten() {
                println!("log: {}", line.as_str().unwrap_or(""));
            }
            match run["status"].as_str() {
                Some("succeeded") => println!(
                    "{}",
                    serde_json::to_string_pretty(&run["result"]).unwrap_or_default()
                ),
                _ => fail(run["error"].as_str().unwrap_or("the run failed")),
            }
        }
        Some("deploy") => {
            let d = dir(1);
            let c = client();
            let preview = deploy_preview(&c, &d).unwrap_or_else(|e| fail(e));
            println!(
                "{} {} (installed: {}). It will be allowed to:",
                preview["display_name"].as_str().unwrap_or("?"),
                preview["version"].as_str().unwrap_or("?"),
                preview["current_version"].as_str().unwrap_or("none")
            );
            for line in preview["permissions"].as_array().into_iter().flatten() {
                println!("  • {}", line.as_str().unwrap_or(""));
            }
            if !has("--yes") {
                print!("Go ahead? [y/N] ");
                let _ = std::io::stdout().flush();
                let mut answer = String::new();
                let _ = std::io::stdin().read_line(&mut answer);
                if !answer.trim().eq_ignore_ascii_case("y") {
                    fail("stopped");
                }
            }
            let _ = deploy(&c, &d).unwrap_or_else(|e| fail(e));
            println!("Installed.");
        }
        Some("registry") => {
            let reg_dir = flag("--registry")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("registry"));
            match positional.get(1).map(|s| s.as_str()) {
                Some("validate") => {
                    let report = homestead_cli::registry::validate_registry(&reg_dir)
                        .unwrap_or_else(|e| fail(e));
                    for (app_id, note) in &report.notes {
                        eprintln!("steward [{}: {}]: {}", app_id, note.level, note.message);
                    }
                    println!(
                        "Registry OK ({} apps, {} advisories).",
                        report.apps_checked, report.advisories_checked
                    );
                }
                Some("build-index") => {
                    let out = homestead_cli::registry::build_registry_index(&reg_dir)
                        .unwrap_or_else(|e| fail(e));
                    println!("Wrote {}.", out.display());
                }
                _ => fail("usage: homestead registry <validate | build-index> [--registry <dir>]"),
            }
        }
        Some("publish") => {
            let d = dir(1);
            let github = flag("--github")
                .unwrap_or_else(|| fail("publish needs --github <owner>/<repo>"));
            let commit = flag("--commit")
                .unwrap_or_else(|| fail("publish needs --commit <40-char-sha>"));
            let out = homestead_cli::registry::publish_bundle(
                &d,
                &homestead_cli::registry::PublishOptions {
                    github,
                    commit,
                    category: flag("--category"),
                    author: flag("--author"),
                    summary: flag("--summary"),
                    path: flag("--path"),
                },
            )
            .unwrap_or_else(|e| fail(e));
            for n in &out.notes {
                eprintln!("steward [{}]: {}", n.level, n.message);
            }
            let json = serde_json::to_string_pretty(&out.entry).expect("json");
            if let Some(out_path) = flag("--out") {
                if let Some(parent) = PathBuf::from(&out_path).parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent).unwrap_or_else(|e| fail(e));
                    }
                }
                std::fs::write(&out_path, format!("{json}\n")).unwrap_or_else(|e| fail(e));
                println!(
                    "Wrote {out_path}. Next: homestead registry build-index && homestead registry validate"
                );
            } else {
                println!("{json}");
            }
        }
        _ => print!("{HELP}"),
    }
}

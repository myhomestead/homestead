mod client;
mod blueprints;

use std::path::PathBuf;

use client::{load_config, save_config, Client, Config};
use serde_json::{json, Value};

const HELP: &str = "homestead: single-binary AI-native AEP backend (SQLite + Data UI + OpenAPI + MCP + AI)

Server, Static Hosting & Dev:
  homestead serve [--dir <path>] [--db <path>] [--database-url <url>] [--listen <addr>] [--origin <url>] [--port <n>] [--public-dir <dir>] [--no-spa-fallback] [--cors-origins <origins>] [--blob-backend local|s3|r2] [--blob-dir <dir>] [--blob-s3-bucket <bucket>] [--blob-s3-endpoint <url>] [--blob-s3-region <region>] [--blob-s3-prefix <prefix>] [--open]
  homestead dev [--port <n>] [--dir <path>] [--public-dir <dir>] [--typegen <file>] [--open]
  homestead up [<dir|file|github:owner/repo[@ref]>] [--port <n>] [--dir <path>] [--mount app|root] [--adopt] [--force-conflicts] [--allow-breaking] [--allow-security-changes] [--prune] [--force-delete-data] [--no-serve] [--yes] [--open]
  homestead superuser create --email <email> --password <pw> [--name <display_name>] [--dir <path>] [--db <path>] [--database-url <url>]
  homestead superuser upsert --email <email> --password <pw> [--name <display_name>] [--dir <path>] [--db <path>] [--database-url <url>]
  homestead superuser list [--dir <path>] [--db <path>] [--database-url <url>] [--json]
  homestead superuser delete <email-or-id> [--dir <path>] [--db <path>] [--database-url <url>]
  homestead status [--json]
  homestead login --hub <url> (--token <token> | --email <email> --password <pw> [--user] | --device [--scopes <s1,s2>] [--name <label>] [--ttl <secs>])
  homestead mcp

Declarative Blueprints (homestead.yaml):
  homestead apply [-f <path|github:...>] [--dry-run] [--adopt] [--force-conflicts] [--allow-breaking] [--allow-security-changes] [--prune] [--force-delete-data] [--reset-seed] [--mount app|root] [--yes] [--json]
  homestead export [-o <file>] [--blueprint-id <id>] [--include-seed] [--json]
  homestead blueprint list [--json]
  homestead blueprint info <id>
  homestead blueprint detach <id> <resource>
  homestead blueprint remove <id> [--prune] [--force-delete-data]

Collections & Data:
  homestead collections [--json]
  homestead collection create <name> --fields <json> [--parent <parent>] [--type-name <singular>] [--prefix <xx>] [--description <text>]
  homestead collection update <name> [--fields <json>] [--type-name <singular>] [--description <text>]
  homestead collection delete <name> [--force]
  homestead query <collection> [--parent <parent>] [--filter <cel>] [--order-by <field>] [--limit <n>] [--json]
  homestead search <query> [--collection <name>] [--filter <cel>] [--mode auto|hybrid|fts|semantic] [--fields <f1,f2>] [--recency-boost] [--limit <n>] [--json]
  homestead search reindex [--collection <name>] [--force]

Client SDK, Agents & OpenAPI:
  homestead typegen [--out <file>]
  homestead openapi [--out <file>]
  homestead context [--out <file>]
  homestead explain --verb <read|create|update|extend|delete> --resource <path> [--actor <actor>] [--input <json>] [--json]
  homestead token create <id> [--name <display_name>] [--kind app|agent] --scopes <s1,s2>
  homestead token attenuate [--scopes <s1,s2>] [--ttl <secs>] [--cel <expr>] [--json]
  homestead token undo <id> [--since <iso>]

Lifecycle Hooks, Actions & Workers:
  homestead worker create [<id>] [--name <display_name>] [--description <text>]
  homestead worker list [--json]
  homestead worker rotate-token <id>
  homestead worker delete <id>
  homestead hook create --collection <name> --event <ev> (--worker <id> | --url <url> | --ai-prompt <text>) [--id <id>] [--priority <n>] [--secret <sec>] [--filter-cel <cel>] [--failure-policy fail_closed|fail_open] [--token-mode none|scoped|delegated_actor] [--scopes <s1,s2>] [--ai-tier fast|smart|vision] [--ai-mode output|mutate|propose|record_create] [--ai-target-collection <col>] [--ai-schema <json>]
  homestead hook list [--collection <name>] [--event <ev>] [--json]
  homestead hook enable <id> | disable <id> | delete <id>
  homestead action create --name <name> --scope collection|record|global [--collection <name>] (--worker <id> | --url <url> | --ai-prompt <text>) [--id <id>] [--mode sync|async] [--allow-cel <cel>] [--require-proposal-cel <cel>] [--input-schema <json>] [--description <text>] [--ai-tier fast|smart|vision] [--ai-schema <json>]
  homestead action list [--collection <name>] [--json]
  homestead action invoke (<id> | <collection>:<name> | <collection>/<id>:<name>) [--input <json>]
  homestead action delete <id>
  homestead schedule create --cron <expr> (--action <id> | --worker <id> | --url <url> | --ai-prompt <text>) [--id <id>] [--name <display_name>] [--description <text>] [--input <json>] [--secret <sec>] [--ai-tier fast|smart|vision] [--ai-mode output|propose|record_create] [--ai-target-collection <col>] [--ai-schema <json>]
  homestead schedule list [--json]
  homestead schedule enable <id> | disable <id> | trigger <id> | delete <id>
  homestead invocation list [--status <st>] [--worker <id>] [--collection <name>] [--limit <n>] [--json]
  homestead invocation get <id>
  homestead invocation replay <id>

Proposals & Guardrails:
  homestead proposal list [--status <pending|needs_revision|approved|rejected|cancelled|expired>] [--limit <n>] [--json]
  homestead proposal get <id> [--json]
  homestead proposal approve <id> [--note <text>] [--force] [--json]
  homestead proposal reject <id> [--reason <text>] [--json]
  homestead proposal request-changes <id> --note <text> [--json]
  homestead proposal undo <id> [--json]
  homestead guardrails [get | set --mode active|propose_only|read_only|paused | limits <app-id> [--max-writes-per-hour <n>] [--max-deletes-per-day <n>] [--on-limit deny|require_proposal]] [--json]

Backups & Info:
  homestead backup [now | list | verify [--recovery-key <key>]]
  homestead --version
";

fn fail(msg: impl std::fmt::Display) -> ! {
    eprintln!("homestead: {msg}");
    std::process::exit(1)
}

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

fn shutdown_grace_period() -> std::time::Duration {
    let secs = std::env::var("HOMESTEAD_SHUTDOWN_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(10)
        .clamp(1, 300);
    std::time::Duration::from_secs(secs)
}

async fn wait_and_shutdown(running: homestead_server::serve::Running) {
    let sig = homestead_server::serve::shutdown_signal().await;
    eprintln!("\nReceived {sig}, shutting down gracefully...");
    running.shutdown(shutdown_grace_period()).await;
}

fn client() -> Client {
    Client::from_config(load_config().unwrap_or_else(|e| fail(e)))
}

fn default_dir() -> PathBuf {
    if let Ok(raw) = std::env::var("HOMESTEAD_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        return PathBuf::from(home).join("homestead");
    }
    PathBuf::from("./homestead")
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let flags_all = |name: &str| -> Vec<String> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < args.len() {
            if args[i] == name {
                if let Some(v) = args.get(i + 1) {
                    out.push(v.clone());
                }
                i += 2;
            } else {
                i += 1;
            }
        }
        out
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
                "--dir"
                    | "--db"
                    | "--database-url"
                    | "--listen"
                    | "--origin"
                    | "--port"
                    | "--hub"
                    | "--token"
                    | "--email"
                    | "--password"
                    | "--fields"
                    | "--parent"
                    | "--type-name"
                    | "--prefix"
                    | "--description"
                    | "--filter"
                    | "--order-by"
                    | "--limit"
                    | "--collection"
                    | "--out"
                    | "--name"
                    | "--kind"
                    | "--scopes"
                    | "--ttl"
                    | "--since"
                    | "--recovery-key"
                    | "--id"
                    | "--event"
                    | "--worker"
                    | "--url"
                    | "--secret"
                    | "--priority"
                    | "--filter-cel"
                    | "--failure-policy"
                    | "--token-mode"
                    | "--scope"
                    | "--mode"
                    | "--allow-cel"
                    | "--require-proposal-cel"
                    | "--input-schema"
                    | "--input"
                    | "--status"
                    | "--note"
                    | "--reason"
                    | "--public-dir"
                    | "--cors-origins"
                    | "--blob-backend"
                    | "--blob-dir"
                    | "--blob-s3-bucket"
                    | "--blob-s3-endpoint"
                    | "--blob-s3-region"
                    | "--blob-s3-prefix"
                    | "--file"
                    | "-f"
                    | "-o"
                    | "--blueprint-id"
                    | "--mount"
                    | "--typegen"
                    | "--verb"
                    | "--resource"
                    | "--actor"
                    | "--cel"
                    | "--cron"
                    | "--action"
                    | "--ai-prompt"
                    | "--ai-tier"
                    | "--ai-mode"
                    | "--ai-target-collection"
                    | "--ai-schema"
                    | "--max-writes-per-hour"
                    | "--max-deletes-per-day"
                    | "--on-limit"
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

    if has("-V")
        || has("--version")
        || matches!(positional.first().map(|s| s.as_str()), Some("version"))
    {
        println!("homestead {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    if has("-h") || has("--help") || positional.is_empty() {
        print!("{HELP}");
        return;
    }

    match positional[0].as_str() {
        "serve" => {
            let dir = flag("--dir").map(PathBuf::from).unwrap_or_else(default_dir);
            let data_dir = dir.join("data");
            std::fs::create_dir_all(&data_dir).unwrap_or_else(|e| fail(e));
            let db = flag("--db").unwrap_or_else(|| {
                data_dir
                    .join("homestead.db")
                    .to_string_lossy()
                    .into_owned()
            });
            let port: u16 = flag("--port")
                .and_then(|p| p.parse().ok())
                .unwrap_or(8787);
            let listen = flag("--listen").unwrap_or_else(|| format!("127.0.0.1:{port}"));
            let origin = flag("--origin").unwrap_or_else(|| format!("http://localhost:{port}"));
            let public_site = flag("--public-dir").map(|p| {
                let path = PathBuf::from(&p);
                if !path.is_dir() {
                    fail(format!("--public-dir does not exist or is not a directory: {p}"));
                }
                homestead_server::StaticSiteConfig::new(path)
                    .with_spa_fallback(!has("--no-spa-fallback"))
            });
            let cors_raw_values = {
                let cli_vals = flags_all("--cors-origins");
                if !cli_vals.is_empty() {
                    cli_vals
                } else {
                    std::env::var("HOMESTEAD_CORS_ORIGINS")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                        .into_iter()
                        .collect()
                }
            };
            let mut cors_origins = Vec::new();
            for raw in cors_raw_values {
                let parsed = homestead_server::parse_cors_origins(&raw)
                    .unwrap_or_else(|e| fail(format!("invalid --cors-origins: {e}")));
                for o in parsed {
                    if !cors_origins.contains(&o) {
                        cors_origins.push(o);
                    }
                }
            }
            let db_cfg = homestead_core::DatabaseConfig::from_env_with_overrides(
                PathBuf::from(&db),
                homestead_core::DatabaseEnvOverrides {
                    url: flag("--database-url"),
                },
            )
            .unwrap_or_else(|e| fail(format!("invalid database config: {e}")));
            let db_backend = db_cfg
                .build()
                .await
                .unwrap_or_else(|e| fail(format!("failed to initialize database backend: {e}")));
            let db_desc = db_backend.describe();

            let blob_cfg = homestead_core::BlobBackendConfig::from_env_with_overrides(
                homestead_core::BlobEnvOverrides {
                    backend: flag("--blob-backend"),
                    local_dir: flag("--blob-dir").map(PathBuf::from),
                    s3_bucket: flag("--blob-s3-bucket"),
                    s3_endpoint: flag("--blob-s3-endpoint"),
                    s3_region: flag("--blob-s3-region"),
                    s3_prefix: flag("--blob-s3-prefix"),
                    s3_path_style: None,
                },
            )
            .unwrap_or_else(|e| fail(format!("invalid blob backend config: {e}")));
            let default_blob_dir = PathBuf::from(format!("{db}.files"));
            let blob_backend = blob_cfg
                .build(default_blob_dir.clone())
                .unwrap_or_else(|e| fail(format!("failed to initialize blob backend: {e}")));
            let blob_desc = blob_backend.describe();

            let listener = tokio::net::TcpListener::bind(&listen)
                .await
                .unwrap_or_else(|e| fail(format!("could not listen on {listen}: {e}")));
            if let (Ok(env_email), Ok(env_pw)) = (
                std::env::var("HOMESTEAD_SUPERUSER_EMAIL"),
                std::env::var("HOMESTEAD_SUPERUSER_PASSWORD"),
            ) {
                if !env_email.trim().is_empty() && !env_pw.is_empty() {
                    let store = homestead_core::Store::open_with_db_and_blobs(
                        db_backend.clone(),
                        default_blob_dir.clone(),
                        blob_backend.clone(),
                        None,
                    )
                    .unwrap_or_else(|e| fail(e));
                    let su = store
                        .upsert_superuser(env_email.trim(), &env_pw, None, "env")
                        .unwrap_or_else(|e| fail(format!("superuser env bootstrap failed: {e}")));
                    println!("Superuser ready: {} ({})", su.email, su.path);
                }
            }
            let running = homestead_server::serve::start_homestead_with_options(
                &db,
                listener,
                &origin,
                homestead_server::serve::ServeOptions {
                    public_site: public_site.clone(),
                    db_backend: Some(db_backend),
                    blob_backend: Some(blob_backend),
                    cors_origins: cors_origins.clone(),
                },
            )
            .await
            .unwrap_or_else(|e| fail(e));

            let console_url = running.console_url();
            println!("Homestead is running!");
            if let Some(site) = &public_site {
                println!("  App UI:   {}/ (from {})", running.local, site.dir.display());
            }
            println!("  Data UI:  {console_url}");
            println!("  AEP API:  {}/v1/", running.local);
            println!("  OpenAPI:  {}/v1/openapi.json", running.local);
            println!("  MCP:      {}/mcp", running.local);
            println!("  Database: {db_desc}");
            println!("  Blobs:    {blob_desc}");
            if !cors_origins.is_empty() {
                println!("  CORS:     {}", cors_origins.join(", "));
            }
            if let Some(code) = &running.setup_code {
                println!("  Setup code: {code}");
            }
            if has("--open") {
                if public_site.is_some() {
                    open_browser(&running.local);
                } else {
                    open_browser(&console_url);
                }
            }
            println!("\nPress Ctrl-C to stop.");
            wait_and_shutdown(running).await;
        }
        "superuser" => {
            let dir = flag("--dir").map(PathBuf::from).unwrap_or_else(default_dir);
            let data_dir = dir.join("data");
            std::fs::create_dir_all(&data_dir).unwrap_or_else(|e| fail(e));
            let db = flag("--db").unwrap_or_else(|| {
                data_dir
                    .join("homestead.db")
                    .to_string_lossy()
                    .into_owned()
            });
            let db_cfg = homestead_core::DatabaseConfig::from_env_with_overrides(
                PathBuf::from(&db),
                homestead_core::DatabaseEnvOverrides {
                    url: flag("--database-url"),
                },
            )
            .unwrap_or_else(|e| fail(format!("invalid database config: {e}")));
            let db_backend = db_cfg
                .build()
                .await
                .unwrap_or_else(|e| fail(format!("failed to initialize database backend: {e}")));
            let store = homestead_core::Store::open_with_db(
                db_backend,
                PathBuf::from(format!("{db}.files")),
            )
            .unwrap_or_else(|e| fail(e));
            let sub = positional.get(1).map(|s| s.as_str());
            match sub {
                Some("create") | Some("upsert") => {
                    let email = flag("--email").unwrap_or_else(|| {
                        fail("usage: homestead superuser create|upsert --email <email> --password <pw>")
                    });
                    let password = flag("--password").unwrap_or_else(|| {
                        fail("usage: homestead superuser create|upsert --email <email> --password <pw>")
                    });
                    let name = flag("--name");
                    let su = if sub == Some("upsert") {
                        store.upsert_superuser(&email, &password, name.as_deref(), "cli")
                    } else {
                        store.create_superuser(&email, &password, name.as_deref(), "cli")
                    }
                    .unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&su).unwrap_or_default());
                    } else {
                        println!("Superuser {}: {} ({})", sub.unwrap_or("ok"), su.email, su.path);
                    }
                }
                Some("list") => {
                    let list = store.list_superusers().unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&list).unwrap_or_default());
                    } else if list.is_empty() {
                        println!("No superusers configured.");
                    } else {
                        for su in list {
                            println!("  {:<22} {:<32} {}", su.path, su.email, su.display_name);
                        }
                    }
                }
                Some("delete") => {
                    let target = positional.get(2).unwrap_or_else(|| {
                        fail("usage: homestead superuser delete <email-or-id>")
                    });
                    store
                        .delete_superuser(target, "cli")
                        .unwrap_or_else(|e| fail(e));
                    println!("Deleted superuser {target}");
                }
                _ => fail(
                    "usage: homestead superuser <create|upsert|list|delete> [--email <e> --password <p>]",
                ),
            }
        }
        "login" => {
            let hub = flag("--hub").unwrap_or_else(|| "http://localhost:8787".into());
            let hub = hub.trim_end_matches('/').to_string();
            if let Some(token) = flag("--token") {
                save_config(&Config {
                    hub: hub.clone(),
                    token,
                    client_id: None,
                    refresh_token: None,
                })
                .unwrap_or_else(|e| fail(e));
                println!("Signed in to {hub}");
            } else if let (Some(email), Some(password)) = (flag("--email"), flag("--password")) {
                let endpoint = if has("--user") {
                    "v1/auth:signInWithPassword"
                } else {
                    "v1/superusers:signInWithPassword"
                };
                let unauth_client = Client::from_config(Config {
                    hub: hub.clone(),
                    token: String::new(),
                    client_id: None,
                    refresh_token: None,
                });
                let res = unauth_client
                    .call(
                        "POST",
                        endpoint,
                        Some(&json!({ "email": email, "password": password, "set_cookie": false })),
                    )
                    .unwrap_or_else(|e| fail(e));
                let token = res["token"]
                    .as_str()
                    .unwrap_or_else(|| fail("server response did not include a token"))
                    .to_string();
                save_config(&Config {
                    hub: hub.clone(),
                    token,
                    client_id: None,
                    refresh_token: None,
                })
                .unwrap_or_else(|e| fail(e));
                println!("Signed in to {hub} as {email}");
            } else if has("--device") {
                let scopes_str = flag("--scopes").unwrap_or_else(|| "*:read".into());
                let name = flag("--name").unwrap_or_else(|| "Homestead CLI".into());
                let ttl: Option<i64> = flag("--ttl").and_then(|s| s.parse().ok());
                let client_id = "homestead-cli".to_string();
                let mut req_body = json!({
                    "client_id": client_id,
                    "client_name": name,
                    "scope": scopes_str,
                });
                if let Some(t) = ttl {
                    req_body["ttl_seconds"] = json!(t);
                }
                let start_url = format!("{hub}/oauth/device/authorize");
                let started: Value = ureq::post(&start_url)
                    .set("Content-Type", "application/json")
                    .send_json(req_body)
                    .unwrap_or_else(|e| fail(format!("device authorize failed: {e}")))
                    .into_json()
                    .unwrap_or_else(|e| fail(format!("invalid response: {e}")));
                let device_code = started["device_code"]
                    .as_str()
                    .unwrap_or_else(|| fail("missing device_code"))
                    .to_string();
                let user_code = started["user_code"].as_str().unwrap_or("?");
                let verify_uri = started["verification_uri_complete"]
                    .as_str()
                    .or_else(|| started["verification_uri"].as_str())
                    .unwrap_or(&hub);
                let interval = started["interval"].as_u64().unwrap_or(2).clamp(1, 10);
                println!("Open this URL to approve access:\n  {verify_uri}\n");
                println!("Enter code: {user_code}\nWaiting for approval...");

                let token_url = format!("{hub}/oauth/token");
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(interval));
                    let resp = ureq::post(&token_url)
                        .set("Content-Type", "application/json")
                        .send_json(json!({
                            "grant_type": homestead_core::DEVICE_GRANT_TYPE,
                            "device_code": device_code,
                            "client_id": client_id,
                        }));
                    match resp {
                        Ok(r) => {
                            let tok_json: Value = r.into_json().unwrap_or_else(|e| fail(e));
                            let token = tok_json["access_token"]
                                .as_str()
                                .unwrap_or_else(|| fail("missing access_token"))
                                .to_string();
                            save_config(&Config {
                                hub: hub.clone(),
                                token,
                                client_id: tok_json["client_id"].as_str().map(str::to_string),
                                refresh_token: None,
                            })
                            .unwrap_or_else(|e| fail(e));
                            println!("Approved! Signed in to {hub} (scoped agent token saved).");
                            break;
                        }
                        Err(ureq::Error::Status(_, r)) => {
                            let err_json: Value = r.into_json().unwrap_or(Value::Null);
                            let err = err_json["error"].as_str().unwrap_or("");
                            if err == "authorization_pending" || err == "slow_down" {
                                continue;
                            }
                            fail(format!(
                                "device authorization failed: {}",
                                err_json["error_description"].as_str().unwrap_or(err)
                            ));
                        }
                        Err(e) => fail(format!("token poll failed: {e}")),
                    }
                }
            } else {
                fail("pass --token <token>, --email <email> --password <password>, or --device");
            }
        }
        "status" => {
            let c = client();
            let caps = c.call("GET", "v1/capabilities", None).unwrap_or_else(|e| fail(e));
            let hs = c.call("GET", "v1/homestead", None).unwrap_or_else(|e| fail(e));
            let types = c.call("GET", "v1/types", None).unwrap_or_else(|e| fail(e));
            let out = json!({
                "capabilities": caps,
                "server": hs,
                "collections": types["results"],
            });
            if has("--json") {
                println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            } else {
                println!(
                    "{} ({})",
                    hs["display_name"].as_str().unwrap_or("Homestead"),
                    caps["edition"].as_str().unwrap_or("homestead")
                );
                println!("  Address:     {}", c.base);
                println!("  OpenAPI:     {}/v1/openapi.json", c.base);
                println!("  MCP:         {}/mcp", c.base);
                println!(
                    "  Collections: {}",
                    types["results"].as_array().map(Vec::len).unwrap_or(0)
                );
            }
        }
        "collections" => {
            let res = client::list_collections(&client()).unwrap_or_else(|e| fail(e));
            if has("--json") {
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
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
        "collection" => {
            let sub = positional.get(1).map(|s| s.as_str());
            match sub {
                Some("create") => {
                    let name = positional.get(2).unwrap_or_else(|| {
                        fail("usage: homestead collection create <name> --fields '<json array>' [--parent <parent>]")
                    });
                    let raw_fields = flag("--fields")
                        .unwrap_or_else(|| fail("--fields '<json array>' is required"));
                    let fields: Value = serde_json::from_str(&raw_fields)
                        .unwrap_or_else(|e| fail(format!("invalid --fields JSON: {e}")));
                    let leaf = name.rsplit('/').next().unwrap_or(name);
                    let type_name = flag("--type-name")
                        .unwrap_or_else(|| leaf.strip_suffix('s').unwrap_or(leaf).to_string());
                    let mut body = json!({
                        "name": name,
                        "type_name": type_name,
                        "fields": fields,
                    });
                    if let Some(parent) = flag("--parent") {
                        body["parent"] = json!(parent);
                    }
                    if let Some(prefix) = flag("--prefix") {
                        body["id_prefix"] = json!(prefix);
                    }
                    if let Some(desc) = flag("--description") {
                        body["description"] = json!(desc);
                    }
                    let created = client()
                        .call("POST", "v1/types", Some(&body))
                        .unwrap_or_else(|e| fail(e));
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&created).unwrap_or_default()
                    );
                }
                Some("update") => {
                    let name = positional.get(2).unwrap_or_else(|| {
                        fail("usage: homestead collection update <name> [--fields '<json>'] [--description <text>]")
                    });
                    let mut body = serde_json::Map::new();
                    if let Some(raw_fields) = flag("--fields") {
                        let fields: Value = serde_json::from_str(&raw_fields)
                            .unwrap_or_else(|e| fail(format!("invalid --fields JSON: {e}")));
                        body.insert("fields".into(), fields);
                    }
                    if let Some(desc) = flag("--description") {
                        body.insert("description".into(), json!(desc));
                    }
                    if let Some(tn) = flag("--type-name") {
                        body.insert("type_name".into(), json!(tn));
                    }
                    if let Some(prefix) = flag("--prefix") {
                        body.insert("id_prefix".into(), json!(prefix));
                    }
                    let updated = client()
                        .call("PATCH", &format!("v1/types/{name}"), Some(&Value::Object(body)))
                        .unwrap_or_else(|e| fail(e));
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&updated).unwrap_or_default()
                    );
                }
                Some("delete") => {
                    let name = positional.get(2).unwrap_or_else(|| {
                        fail("usage: homestead collection delete <name> [--force]")
                    });
                    let suffix = if has("--force") { "?force=true" } else { "" };
                    let res = client()
                        .call("DELETE", &format!("v1/types/{name}{suffix}"), None)
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                _ => fail("usage: homestead collection <create|update|delete> <name> ..."),
            }
        }
        "query" => {
            let coll = positional
                .get(1)
                .unwrap_or_else(|| fail("usage: homestead query <collection> [--parent <parent>] [--filter <cel>]"));
            let limit: usize = flag("--limit").and_then(|n| n.parse().ok()).unwrap_or(50);
            let res = client::query_collection(
                &client(),
                coll,
                flag("--parent").as_deref(),
                flag("--filter").as_deref(),
                flag("--order-by").as_deref(),
                limit,
            )
            .unwrap_or_else(|e| fail(e));
            println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
        }
        "search" => {
            if positional.get(1).map(|s| s.as_str()) == Some("reindex") {
                let res = client::reindex_search(
                    &client(),
                    flag("--collection").as_deref(),
                    has("--force"),
                )
                .unwrap_or_else(|e| fail(e));
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            } else {
                let q = positional
                    .get(1)
                    .unwrap_or_else(|| fail("usage: homestead search <query> | homestead search reindex"));
                let limit: usize = flag("--limit").and_then(|n| n.parse().ok()).unwrap_or(25);
                let coll = flag("--collection");
                let filt = flag("--filter");
                let mode = flag("--mode");
                let fields = flag("--fields");
                let res = client::search_records_with_params(
                    &client(),
                    q,
                    &client::SearchRecordsParams {
                        collection: coll.as_deref(),
                        filter: filt.as_deref(),
                        mode: mode.as_deref(),
                        fields: fields.as_deref(),
                        recency_boost: has("--recency-boost"),
                        limit,
                    },
                )
                .unwrap_or_else(|e| fail(e));
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            }
        }
        "typegen" => {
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
        "openapi" => {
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
        "token" => {
            let sub = positional.get(1).map(|s| s.as_str());
            match sub {
                Some("create") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead token create <id> --scopes <s1,s2>"));
                    let scopes_raw = flag("--scopes")
                        .unwrap_or_else(|| fail("--scopes <s1,s2> is required (e.g. recipes:write,ai:use)"));
                    let scopes: Vec<String> = scopes_raw
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    let display_name = flag("--name").unwrap_or_else(|| id.to_string());
                    let client_kind = flag("--kind").unwrap_or_else(|| "app".into());
                    let c = client();
                    let _ = c
                        .call(
                            "POST",
                            &format!("v1/apps?id={id}"),
                            Some(&json!({
                                "display_name": display_name,
                                "client_kind": client_kind,
                                "scopes": scopes,
                            })),
                        )
                        .unwrap_or_else(|e| fail(e));
                    let issued = c
                        .call("POST", &format!("v1/apps/{id}:issueToken"), Some(&json!({})))
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&issued).unwrap_or_default());
                }
                Some("attenuate") => {
                    let mut body = json!({});
                    if let Some(scopes_raw) = flag("--scopes") {
                        let scopes: Vec<String> = scopes_raw
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect();
                        body["scopes"] = json!(scopes);
                    }
                    if let Some(ttl_raw) = flag("--ttl") {
                        let ttl: i64 = ttl_raw
                            .parse()
                            .unwrap_or_else(|_| fail("--ttl must be an integer number of seconds"));
                        body["ttl_seconds"] = json!(ttl);
                    }
                    if let Some(cel) = flag("--cel") {
                        body["cel_constraint"] = json!(cel);
                    }
                    let issued = client()
                        .call("POST", "v1/tokens:attenuate", Some(&body))
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&issued).unwrap_or_default());
                }
                Some("undo") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead token undo <id> [--since <iso>]"));
                    let report = client::undo_app_changes(&client(), id, flag("--since").as_deref())
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
                }
                _ => fail("usage: homestead token <create|attenuate|undo> ..."),
            }
        }
        "context" => {
            let text = client()
                .call_text("GET", "llms.txt")
                .unwrap_or_else(|e| fail(e));
            if let Some(out) = flag("--out") {
                let path = PathBuf::from(&out);
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent).unwrap_or_else(|e| fail(e));
                    }
                }
                std::fs::write(&path, &text).unwrap_or_else(|e| fail(e));
                println!("wrote {}", path.display());
            } else {
                print!("{text}");
            }
        }
        "explain" => {
            let verb = flag("--verb").unwrap_or_else(|| {
                fail("usage: homestead explain --verb <read|create|update|extend|delete> --resource <path> [--actor <actor>] [--input <json>] [--json]")
            });
            let resource = flag("--resource").unwrap_or_else(|| {
                fail("usage: homestead explain --verb <read|create|update|extend|delete> --resource <path> [--actor <actor>] [--input <json>] [--json]")
            });
            let mut body = json!({
                "verb": verb,
                "resource": resource,
            });
            if let Some(actor) = flag("--actor") {
                body["actor"] = json!(actor);
            }
            if let Some(raw_input) = flag("--input") {
                let parsed: Value = serde_json::from_str(&raw_input)
                    .unwrap_or_else(|e| fail(format!("--input must be valid JSON: {e}")));
                body["input"] = parsed;
            }
            let res = client()
                .call("POST", "v1/policies:explain", Some(&body))
                .unwrap_or_else(|e| fail(e));
            if has("--json") {
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            } else {
                let dec = res["decision"].as_str().unwrap_or("unknown");
                println!("Decision: {dec}");
                if let Some(reason) = res["reason"].as_str() {
                    println!("Reason:   {reason}");
                }
                if let Some(redacted) = res["redacted_fields"].as_array() {
                    if !redacted.is_empty() {
                        let names: Vec<&str> = redacted.iter().filter_map(Value::as_str).collect();
                        println!("Redacted: {}", names.join(", "));
                    }
                }
                if let Some(hooks) = res["matched_hooks"].as_array() {
                    if !hooks.is_empty() {
                        let names: Vec<&str> = hooks
                            .iter()
                            .filter_map(|h| h["path"].as_str())
                            .collect();
                        println!("Hooks:    {}", names.join(", "));
                    }
                }
                if let Some(trace) = res["trace"].as_array() {
                    println!("Trace:");
                    for step in trace {
                        println!(
                            "  - [{}] {} => {}",
                            step["layer"].as_str().unwrap_or(""),
                            step["rule"].as_str().unwrap_or(""),
                            step["result"].as_str().unwrap_or("")
                        );
                    }
                }
            }
        }
        "mcp" => {
            let base = load_config()
                .map(|c| c.hub)
                .unwrap_or_else(|_| "http://localhost:8787".into());
            let url = format!("{}/mcp", base.trim_end_matches('/'));
            println!("Claude Code:");
            println!("  claude mcp add --transport http homestead {url}\n");
            println!(".mcp.json / Cursor:");
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "mcpServers": {
                        "homestead": {
                            "type": "http",
                            "url": url
                        }
                    }
                }))
                .unwrap_or_default()
            );
        }
        "worker" => {
            let c = client();
            match positional.get(1).map(|s| s.as_str()) {
                Some("create") => {
                    let mut body = json!({});
                    if let Some(id) = positional.get(2).map(|s| (*s).clone()).or_else(|| flag("--id")) {
                        body["id"] = json!(id);
                    }
                    if let Some(name) = flag("--name") {
                        body["display_name"] = json!(name);
                    }
                    if let Some(desc) = flag("--description") {
                        body["description"] = json!(desc);
                    }
                    let res = c.call("POST", "v1/workers", Some(&body)).unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("list") | None => {
                    let res = c.call("GET", "v1/workers", None).unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        for w in res["results"].as_array().cloned().unwrap_or_default() {
                            let status = if w["disabled"].as_bool().unwrap_or(false) {
                                "disabled"
                            } else if w["online"].as_bool().unwrap_or(false) {
                                "online"
                            } else {
                                "offline"
                            };
                            println!(
                                "{}\t{}\t{}",
                                w["id"].as_str().unwrap_or(""),
                                status,
                                w["display_name"].as_str().unwrap_or("")
                            );
                        }
                    }
                }
                Some("rotate-token") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead worker rotate-token <id>"));
                    let res = c
                        .call("POST", &format!("v1/workers/{id}:rotateToken"), Some(&json!({})))
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("delete") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead worker delete <id>"));
                    let res = c
                        .call("DELETE", &format!("v1/workers/{id}"), None)
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some(other) => fail(format!("unknown worker subcommand \"{other}\"")),
            }
        }
        "hook" => {
            let c = client();
            match positional.get(1).map(|s| s.as_str()) {
                Some("create") => {
                    let collection = flag("--collection")
                        .unwrap_or_else(|| fail("--collection is required"));
                    let event = flag("--event").unwrap_or_else(|| fail("--event is required"));
                    let worker_id = flag("--worker");
                    let http_url = flag("--url");
                    let ai_prompt = flag("--ai-prompt");
                    let transport = if worker_id.is_some() {
                        "pull"
                    } else if http_url.is_some() {
                        "http"
                    } else if ai_prompt.is_some() {
                        "ai"
                    } else {
                        fail("one of --worker <id>, --url <url>, or --ai-prompt <text> is required")
                    };
                    let mut body = json!({
                        "collection": collection,
                        "event": event,
                        "transport": transport,
                    });
                    if let Some(id) = flag("--id") {
                        body["id"] = json!(id);
                    }
                    if let Some(w) = worker_id {
                        body["worker_id"] = json!(w);
                    }
                    if let Some(u) = http_url {
                        body["http_url"] = json!(u);
                    }
                    if let Some(prompt) = ai_prompt {
                        let mut ai_cfg = json!({
                            "prompt": prompt,
                            "tier": flag("--ai-tier").unwrap_or_else(|| "fast".into()),
                            "mode": flag("--ai-mode").unwrap_or_else(|| "output".into()),
                        });
                        if let Some(tc) = flag("--ai-target-collection") {
                            ai_cfg["target_collection"] = json!(tc);
                        }
                        if let Some(raw_schema) = flag("--ai-schema") {
                            let parsed: Value = serde_json::from_str(&raw_schema)
                                .unwrap_or_else(|e| fail(format!("invalid --ai-schema JSON: {e}")));
                            ai_cfg["output_schema"] = parsed;
                        }
                        body["ai_config"] = ai_cfg;
                    }
                    if let Some(s) = flag("--secret") {
                        body["http_secret"] = json!(s);
                    }
                    if let Some(p) = flag("--priority") {
                        let prio: i64 = p.parse().unwrap_or_else(|_| fail("--priority must be an integer"));
                        body["priority"] = json!(prio);
                    }
                    if let Some(f) = flag("--filter-cel") {
                        body["filter_cel"] = json!(f);
                    }
                    if let Some(fp) = flag("--failure-policy") {
                        body["failure_policy"] = json!(fp);
                    }
                    if let Some(tm) = flag("--token-mode") {
                        body["token_mode"] = json!(tm);
                    }
                    if let Some(sc) = flag("--scopes") {
                        let list: Vec<String> = sc
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                        body["token_scopes"] = json!(list);
                    }
                    let res = c.call("POST", "v1/hooks", Some(&body)).unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("list") | None => {
                    let mut q = Vec::new();
                    if let Some(col) = flag("--collection") {
                        q.push(format!("collection={}", client::encode_query_value(&col)));
                    }
                    if let Some(ev) = flag("--event") {
                        q.push(format!("event={}", client::encode_query_value(&ev)));
                    }
                    let path = if q.is_empty() {
                        "v1/hooks".to_string()
                    } else {
                        format!("v1/hooks?{}", q.join("&"))
                    };
                    let res = c.call("GET", &path, None).unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        for h in res["results"].as_array().cloned().unwrap_or_default() {
                            println!(
                                "{}\t{}\t{}\t{}\tenabled={}",
                                h["id"].as_str().unwrap_or(""),
                                h["collection"].as_str().unwrap_or(""),
                                h["event"].as_str().unwrap_or(""),
                                h["transport"].as_str().unwrap_or(""),
                                h["enabled"].as_bool().unwrap_or(true)
                            );
                        }
                    }
                }
                Some("enable") | Some("disable") => {
                    let enabled = positional.get(1).map(|s| s.as_str()) == Some("enable");
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead hook <enable|disable> <id>"));
                    let res = c
                        .call("PATCH", &format!("v1/hooks/{id}"), Some(&json!({ "enabled": enabled })))
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("delete") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead hook delete <id>"));
                    let res = c
                        .call("DELETE", &format!("v1/hooks/{id}"), None)
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some(other) => fail(format!("unknown hook subcommand \"{other}\"")),
            }
        }
        "action" => {
            let c = client();
            match positional.get(1).map(|s| s.as_str()) {
                Some("create") => {
                    let name = flag("--name").unwrap_or_else(|| fail("--name is required"));
                    let scope = flag("--scope").unwrap_or_else(|| "collection".into());
                    let worker_id = flag("--worker");
                    let http_url = flag("--url");
                    let ai_prompt = flag("--ai-prompt");
                    let transport = if worker_id.is_some() {
                        "pull"
                    } else if http_url.is_some() {
                        "http"
                    } else if ai_prompt.is_some() {
                        "ai"
                    } else {
                        fail("one of --worker <id>, --url <url>, or --ai-prompt <text> is required")
                    };
                    let mut body = json!({
                        "name": name,
                        "scope": scope,
                        "transport": transport,
                        "execution_mode": flag("--mode").unwrap_or_else(|| "sync".into()),
                        "allow_cel": flag("--allow-cel").unwrap_or_else(|| "actor.is_authenticated == true".into()),
                    });
                    if let Some(id) = flag("--id") {
                        body["id"] = json!(id);
                    }
                    if let Some(col) = flag("--collection") {
                        body["collection"] = json!(col);
                    }
                    if let Some(w) = worker_id {
                        body["worker_id"] = json!(w);
                    }
                    if let Some(u) = http_url {
                        body["http_url"] = json!(u);
                    }
                    if let Some(prompt) = ai_prompt {
                        let mut ai_cfg = json!({
                            "prompt": prompt,
                            "tier": flag("--ai-tier").unwrap_or_else(|| "fast".into()),
                            "mode": "output",
                        });
                        if let Some(raw_schema) = flag("--ai-schema") {
                            let parsed: Value = serde_json::from_str(&raw_schema)
                                .unwrap_or_else(|e| fail(format!("invalid --ai-schema JSON: {e}")));
                            ai_cfg["output_schema"] = parsed;
                        }
                        body["ai_config"] = ai_cfg;
                    }
                    if let Some(s) = flag("--secret") {
                        body["http_secret"] = json!(s);
                    }
                    if let Some(d) = flag("--description") {
                        body["description"] = json!(d);
                    }
                    if let Some(rp) = flag("--require-proposal-cel") {
                        body["require_proposal_cel"] = json!(rp);
                    }
                    if let Some(raw_schema) = flag("--input-schema") {
                        let parsed: Value = serde_json::from_str(&raw_schema)
                            .unwrap_or_else(|e| fail(format!("invalid --input-schema JSON: {e}")));
                        body["input_schema"] = parsed;
                    }
                    let res = c.call("POST", "v1/actions", Some(&body)).unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("list") | None => {
                    let path = match flag("--collection") {
                        Some(col) => format!("v1/actions?collection={}", client::encode_query_value(&col)),
                        None => "v1/actions".to_string(),
                    };
                    let res = c.call("GET", &path, None).unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        for a in res["results"].as_array().cloned().unwrap_or_default() {
                            println!(
                                "{}\t{}\t{}\t{}",
                                a["id"].as_str().unwrap_or(""),
                                a["scope"].as_str().unwrap_or(""),
                                a["execution_mode"].as_str().unwrap_or(""),
                                a["collection"].as_str().unwrap_or("-")
                            );
                        }
                    }
                }
                Some("invoke") => {
                    let target = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead action invoke (<id> | <collection>:<name> | <collection>/<id>:<name>) [--input <json>]"));
                    let input: Value = match flag("--input") {
                        Some(raw) => serde_json::from_str(&raw)
                            .unwrap_or_else(|e| fail(format!("invalid --input JSON: {e}"))),
                        None => json!({}),
                    };
                    let path = if target.contains(':') {
                        format!("v1/{}", target.trim_start_matches('/'))
                    } else {
                        format!("v1/actions/{target}:invoke")
                    };
                    let res = c.call("POST", &path, Some(&input)).unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("delete") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead action delete <id>"));
                    let res = c
                        .call("DELETE", &format!("v1/actions/{id}"), None)
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some(other) => fail(format!("unknown action subcommand \"{other}\"")),
            }
        }
        "schedule" => {
            let c = client();
            match positional.get(1).map(|s| s.as_str()) {
                Some("create") => {
                    let cron = flag("--cron").unwrap_or_else(|| fail("--cron is required"));
                    let action_id = flag("--action");
                    let worker_id = flag("--worker");
                    let http_url = flag("--url");
                    let ai_prompt = flag("--ai-prompt");
                    let target_kind = if action_id.is_some() {
                        "action"
                    } else if worker_id.is_some() {
                        "worker"
                    } else if http_url.is_some() {
                        "http"
                    } else if ai_prompt.is_some() {
                        "ai"
                    } else {
                        fail("one of --action <id>, --worker <id>, --url <url>, or --ai-prompt <text> is required")
                    };
                    let mut body = json!({
                        "cron_expr": cron,
                        "target_kind": target_kind,
                    });
                    if let Some(id) = flag("--id") {
                        body["id"] = json!(id);
                    }
                    if let Some(name) = flag("--name") {
                        body["display_name"] = json!(name);
                    }
                    if let Some(desc) = flag("--description") {
                        body["description"] = json!(desc);
                    }
                    if let Some(a) = action_id {
                        body["action_id"] = json!(a);
                    }
                    if let Some(w) = worker_id {
                        body["worker_id"] = json!(w);
                    }
                    if let Some(u) = http_url {
                        body["http_url"] = json!(u);
                    }
                    if let Some(sec) = flag("--secret") {
                        body["http_secret"] = json!(sec);
                    }
                    if let Some(raw_input) = flag("--input") {
                        let parsed: Value = serde_json::from_str(&raw_input)
                            .unwrap_or_else(|e| fail(format!("invalid --input JSON: {e}")));
                        body["input"] = parsed;
                    }
                    if let Some(prompt) = ai_prompt {
                        let mut ai_cfg = json!({
                            "prompt": prompt,
                            "tier": flag("--ai-tier").unwrap_or_else(|| "fast".into()),
                            "mode": flag("--ai-mode").unwrap_or_else(|| "output".into()),
                        });
                        if let Some(tc) = flag("--ai-target-collection") {
                            ai_cfg["target_collection"] = json!(tc);
                        }
                        if let Some(raw_schema) = flag("--ai-schema") {
                            let parsed: Value = serde_json::from_str(&raw_schema)
                                .unwrap_or_else(|e| fail(format!("invalid --ai-schema JSON: {e}")));
                            ai_cfg["output_schema"] = parsed;
                        }
                        body["ai_config"] = ai_cfg;
                    }
                    let res = c.call("POST", "v1/schedules", Some(&body)).unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("list") | None => {
                    let res = c.call("GET", "v1/schedules", None).unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        for s in res["results"].as_array().cloned().unwrap_or_default() {
                            println!(
                                "{}\t{}\t{}\tenabled={}\tnext={}",
                                s["id"].as_str().unwrap_or(""),
                                s["cron_expr"].as_str().unwrap_or(""),
                                s["target_kind"].as_str().unwrap_or(""),
                                s["enabled"].as_bool().unwrap_or(true),
                                s["next_run_time"].as_str().unwrap_or("-")
                            );
                        }
                    }
                }
                Some("enable") | Some("disable") => {
                    let enabled = positional.get(1).map(|s| s.as_str()) == Some("enable");
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead schedule <enable|disable> <id>"));
                    let res = c
                        .call("PATCH", &format!("v1/schedules/{id}"), Some(&json!({ "enabled": enabled })))
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("trigger") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead schedule trigger <id>"));
                    let res = c
                        .call("POST", &format!("v1/schedules/{id}:trigger"), Some(&json!({})))
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("delete") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead schedule delete <id>"));
                    let res = c
                        .call("DELETE", &format!("v1/schedules/{id}"), None)
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some(other) => fail(format!("unknown schedule subcommand \"{other}\"")),
            }
        }
        "invocation" => {
            let c = client();
            match positional.get(1).map(|s| s.as_str()) {
                Some("list") | None => {
                    let mut q = Vec::new();
                    if let Some(st) = flag("--status") {
                        q.push(format!("status={}", client::encode_query_value(&st)));
                    }
                    if let Some(w) = flag("--worker") {
                        q.push(format!("worker_id={}", client::encode_query_value(&w)));
                    }
                    if let Some(col) = flag("--collection") {
                        q.push(format!("collection={}", client::encode_query_value(&col)));
                    }
                    if let Some(lim) = flag("--limit") {
                        q.push(format!("limit={}", client::encode_query_value(&lim)));
                    }
                    let path = if q.is_empty() {
                        "v1/invocations".to_string()
                    } else {
                        format!("v1/invocations?{}", q.join("&"))
                    };
                    let res = c.call("GET", &path, None).unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        for inv in res["results"].as_array().cloned().unwrap_or_default() {
                            println!(
                                "{}\t{}\t{}\t{}/{}\tattempts={}/{}",
                                inv["id"].as_str().unwrap_or(""),
                                inv["status"].as_str().unwrap_or(""),
                                inv["kind"].as_str().unwrap_or(""),
                                inv["target_kind"].as_str().unwrap_or(""),
                                inv["target_id"].as_str().unwrap_or(""),
                                inv["attempt"].as_i64().unwrap_or(0),
                                inv["max_attempts"].as_i64().unwrap_or(1)
                            );
                        }
                    }
                }
                Some("get") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead invocation get <id>"));
                    let res = c
                        .call("GET", &format!("v1/invocations/{id}"), None)
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("replay") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead invocation replay <id>"));
                    let res = c
                        .call("POST", &format!("v1/invocations/{id}:replay"), Some(&json!({})))
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some(other) => fail(format!("unknown invocation subcommand \"{other}\"")),
            }
        }
        "proposal" | "proposals" => {
            let c = client();
            let normalize_id = |raw: &str| raw.strip_prefix("proposals/").unwrap_or(raw).to_string();
            match positional.get(1).map(|s| s.as_str()) {
                Some("list") | None => {
                    let mut q = Vec::new();
                    if let Some(st) = flag("--status") {
                        q.push(format!("status={}", client::encode_query_value(&st)));
                    }
                    if let Some(lim) = flag("--limit") {
                        q.push(format!("max_page_size={}", client::encode_query_value(&lim)));
                    }
                    let path = if q.is_empty() {
                        "v1/proposals".to_string()
                    } else {
                        format!("v1/proposals?{}", q.join("&"))
                    };
                    let res = c.call("GET", &path, None).unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        let items = res["results"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() {
                            println!("No proposals found.");
                        } else {
                            for p in items {
                                println!(
                                    "{}\t{}\t{}\t{}\t{}",
                                    p["id"].as_str().unwrap_or(""),
                                    p["status"].as_str().unwrap_or(""),
                                    p["proposed_by"].as_str().unwrap_or(""),
                                    p["title"].as_str().unwrap_or(""),
                                    p["create_time"].as_str().unwrap_or("")
                                );
                            }
                        }
                    }
                }
                Some("get") | Some("show") => {
                    let raw = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead proposal get <id> [--json]"));
                    let id = normalize_id(raw);
                    let res = c
                        .call("GET", &format!("v1/proposals/{id}"), None)
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("approve") => {
                    let raw = positional.get(2).unwrap_or_else(|| {
                        fail("usage: homestead proposal approve <id> [--note <text>] [--force] [--json]")
                    });
                    let id = normalize_id(raw);
                    let mut body = json!({ "force": has("--force") });
                    if let Some(note) = flag("--note") {
                        body["note"] = json!(note);
                    }
                    let res = c
                        .call("POST", &format!("v1/proposals/{id}:approve"), Some(&body))
                        .unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        let prop = &res["proposal"];
                        println!(
                            "Approved {} (decided_by={})",
                            prop["path"].as_str().unwrap_or(&format!("proposals/{id}")),
                            prop["decided_by"].as_str().unwrap_or("")
                        );
                    }
                }
                Some("reject") | Some("deny") => {
                    let raw = positional.get(2).unwrap_or_else(|| {
                        fail("usage: homestead proposal reject <id> [--reason <text>] [--json]")
                    });
                    let id = normalize_id(raw);
                    let mut body = json!({});
                    if let Some(reason) = flag("--reason") {
                        body["reason"] = json!(reason);
                    }
                    let res = c
                        .call("POST", &format!("v1/proposals/{id}:reject"), Some(&body))
                        .unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        let prop = &res["proposal"];
                        println!(
                            "Rejected {} (decided_by={})",
                            prop["path"].as_str().unwrap_or(&format!("proposals/{id}")),
                            prop["decided_by"].as_str().unwrap_or("")
                        );
                    }
                }
                Some("request-changes") => {
                    let raw = positional.get(2).unwrap_or_else(|| {
                        fail("usage: homestead proposal request-changes <id> --note <text> [--json]")
                    });
                    let id = normalize_id(raw);
                    let note = flag("--note")
                        .unwrap_or_else(|| fail("--note <text> is required for request-changes"));
                    let res = c
                        .call(
                            "POST",
                            &format!("v1/proposals/{id}:requestChanges"),
                            Some(&json!({ "note": note })),
                        )
                        .unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        let prop = &res["proposal"];
                        println!(
                            "Requested changes on {} (status={})",
                            prop["path"].as_str().unwrap_or(&format!("proposals/{id}")),
                            prop["status"].as_str().unwrap_or("needs_revision")
                        );
                    }
                }
                Some("undo") => {
                    let raw = positional.get(2).unwrap_or_else(|| {
                        fail("usage: homestead proposal undo <id> [--json]")
                    });
                    let id = normalize_id(raw);
                    let res = c
                        .call("POST", &format!("v1/proposals/{id}:undo"), Some(&json!({})))
                        .unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        let undo = &res["undo"];
                        println!(
                            "Undid proposals/{id} (restored={}, deleted={})",
                            undo["restored"].as_u64().unwrap_or(0),
                            undo["deleted"].as_u64().unwrap_or(0)
                        );
                    }
                }
                Some(other) => fail(format!("unknown proposal subcommand \"{other}\"")),
            }
        }
        "guardrails" => {
            let c = client();
            match positional.get(1).map(|s| s.as_str()) {
                None | Some("get") => {
                    let res = c
                        .call("GET", "v1/homestead/agent-guardrails", None)
                        .unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        println!(
                            "agent_mode={}",
                            res["agent_mode"].as_str().unwrap_or("active")
                        );
                        if let Some(limits) = res["write_limits"].as_array() {
                            for l in limits {
                                println!(
                                    "  apps/{}\twrites/hr={}\tdeletes/day={}\ton_limit={}",
                                    l["app_id"].as_str().unwrap_or(""),
                                    l["max_writes_per_hour"]
                                        .as_i64()
                                        .map(|n| n.to_string())
                                        .unwrap_or_else(|| "-".into()),
                                    l["max_deletes_per_day"]
                                        .as_i64()
                                        .map(|n| n.to_string())
                                        .unwrap_or_else(|| "-".into()),
                                    l["on_limit"].as_str().unwrap_or("require_proposal"),
                                );
                            }
                        }
                    }
                }
                Some("set") => {
                    let mode = flag("--mode").unwrap_or_else(|| {
                        fail("usage: homestead guardrails set --mode active|propose_only|read_only|paused")
                    });
                    let res = c
                        .call(
                            "PATCH",
                            "v1/homestead/agent-guardrails",
                            Some(&json!({ "agent_mode": mode })),
                        )
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("limits") => {
                    let app_id = positional.get(2).unwrap_or_else(|| {
                        fail("usage: homestead guardrails limits <app-id> [--max-writes-per-hour <n>] [--max-deletes-per-day <n>] [--on-limit deny|require_proposal]")
                    });
                    let app_id = app_id.strip_prefix("apps/").unwrap_or(app_id);
                    let mut body = json!({});
                    if let Some(w) = flag("--max-writes-per-hour") {
                        let n: i64 = w
                            .parse()
                            .unwrap_or_else(|_| fail("--max-writes-per-hour must be an integer"));
                        body["max_writes_per_hour"] = json!(n);
                    }
                    if let Some(d) = flag("--max-deletes-per-day") {
                        let n: i64 = d
                            .parse()
                            .unwrap_or_else(|_| fail("--max-deletes-per-day must be an integer"));
                        body["max_deletes_per_day"] = json!(n);
                    }
                    if let Some(ol) = flag("--on-limit") {
                        body["on_limit"] = json!(ol);
                    }
                    let res = if body.as_object().is_some_and(|o| o.is_empty()) {
                        c.call("GET", &format!("v1/apps/{app_id}/guardrails"), None)
                            .unwrap_or_else(|e| fail(e))
                    } else {
                        c.call(
                            "PATCH",
                            &format!("v1/apps/{app_id}/guardrails"),
                            Some(&body),
                        )
                        .unwrap_or_else(|e| fail(e))
                    };
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some(other) => fail(format!("unknown guardrails subcommand \"{other}\"")),
            }
        }
        "backup" => {
            let c = client();
            match positional.get(1).map(|s| s.as_str()) {
                None | Some("now") => {
                    let res = c
                        .call("POST", "v1/homestead:backup", Some(&json!({})))
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("list") => {
                    let res = c.call("GET", "v1/backups", None).unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("verify") => {
                    let mut body = json!({});
                    if let Some(rk) = flag("--recovery-key") {
                        body["recovery_key"] = json!(rk);
                    }
                    let res = c
                        .call("POST", "v1/homestead:verifyBackup", Some(&body))
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some(other) => fail(format!("unknown backup subcommand \"{other}\"")),
            }
        }
        "up" => {
            let target = positional.get(1).map(|s| s.as_str()).unwrap_or(".");
            let dir = flag("--dir").map(PathBuf::from).unwrap_or_else(default_dir);
            let data_dir = dir.join("data");
            let blueprints_cache = dir.join("blueprints");
            std::fs::create_dir_all(&data_dir).unwrap_or_else(|e| fail(e));
            std::fs::create_dir_all(&blueprints_cache).unwrap_or_else(|e| fail(e));
            let db = flag("--db").unwrap_or_else(|| {
                data_dir
                    .join("homestead.db")
                    .to_string_lossy()
                    .into_owned()
            });

            let loaded = blueprints::load_blueprint(target, &blueprints_cache).unwrap_or_else(|e| fail(e));
            let mount_override = flag("--mount")
                .map(|m| homestead_core::SiteMount::parse(&m).unwrap_or_else(|e| fail(e)));
            let opts = homestead_core::PlanOptions {
                adopt: has("--adopt"),
                force_conflicts: has("--force-conflicts"),
                allow_breaking: has("--allow-breaking"),
                allow_security_changes: has("--allow-security-changes"),
                prune: has("--prune"),
                force_delete_data: has("--force-delete-data"),
                reset_seed: has("--reset-seed"),
                mount_override,
                source: loaded.source.clone(),
                resolved_site_dir: loaded
                    .resolved_site_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
            };

            let db_cfg = homestead_core::DatabaseConfig::from_env_with_overrides(
                PathBuf::from(&db),
                homestead_core::DatabaseEnvOverrides {
                    url: flag("--database-url"),
                },
            )
            .unwrap_or_else(|e| fail(format!("invalid database config: {e}")));
            let db_backend = db_cfg
                .build()
                .await
                .unwrap_or_else(|e| fail(format!("failed to initialize database backend: {e}")));
            let store = homestead_core::Store::open_with_db(
                db_backend,
                PathBuf::from(format!("{db}.files")),
            )
            .unwrap_or_else(|e| fail(e));
            let plan = store
                .plan_blueprint(&loaded.manifest, &opts)
                .unwrap_or_else(|e| fail(e));
            blueprints::print_plan(&plan);

            if plan.has_blocking_conflicts() {
                fail(format!(
                    "{} conflict(s) detected; no changes were written",
                    plan.conflicts.len()
                ));
            }

            let needs_confirm = loaded.is_remote
                || !plan.external_webhooks.is_empty()
                || !plan.security_warnings.is_empty()
                || has("--force-delete-data");
            if needs_confirm
                && !has("--yes")
                && !blueprints::confirm_prompt(&format!("Apply blueprint \"{}\"?", loaded.manifest.blueprint.id))
            {
                println!("Cancelled.");
                return;
            }

            let applied = store
                .apply_blueprint(&loaded.manifest, &opts, "cli")
                .unwrap_or_else(|e| fail(e));
            blueprints::print_minted_credentials(&applied.minted_credentials);
            drop(store);

            if has("--no-serve") {
                println!(
                    "\nBlueprint \"{}\" applied to {db}.",
                    applied.blueprint.id
                );
                return;
            }

            let port: u16 = flag("--port")
                .and_then(|p| p.parse().ok())
                .unwrap_or(8787);
            let listen = flag("--listen").unwrap_or_else(|| format!("127.0.0.1:{port}"));
            let origin = flag("--origin").unwrap_or_else(|| format!("http://localhost:{port}"));
            let root_site = if applied.blueprint.site_mount == "root" {
                applied.blueprint.site_dir.as_ref().map(|d| {
                    homestead_server::StaticSiteConfig::new(d)
                        .with_spa_fallback(applied.blueprint.site_spa_fallback)
                        .with_blueprint_id(applied.blueprint.id.clone())
                })
            } else {
                None
            };

            let listener = tokio::net::TcpListener::bind(&listen)
                .await
                .unwrap_or_else(|e| fail(format!("could not listen on {listen}: {e}")));
            let running = homestead_server::serve::start_homestead_with_site(
                &db,
                listener,
                &origin,
                root_site.clone(),
            )
            .await
            .unwrap_or_else(|e| fail(e));

            let console_url = running.console_url();
            println!("\nHomestead is running with blueprint \"{}\"!", applied.blueprint.id);
            let mut primary_url = console_url.clone();
            if root_site.is_some() {
                primary_url = format!("{}/", running.local);
                println!("  App UI:   {primary_url}");
            } else if applied.blueprint.site_dir.is_some() {
                let sub_url = format!(
                    "http://{}.apps.localhost:{}/",
                    applied.blueprint.id,
                    running.addr.port()
                );
                primary_url = sub_url.clone();
                println!("  App UI:   {sub_url} (or {}/apps/{}/)", running.local, applied.blueprint.id);
            }
            println!("  Data UI:  {console_url}");
            println!("  AEP API:  {}/v1/", running.local);
            println!("  OpenAPI:  {}/v1/openapi.json", running.local);
            println!("  MCP:      {}/mcp", running.local);
            println!("  Database: {db}");
            if let Some(code) = &running.setup_code {
                println!("  Setup code: {code}");
            }
            if has("--open") {
                open_browser(&primary_url);
            }
            println!("\nPress Ctrl-C to stop.");
            wait_and_shutdown(running).await;
        }
        "dev" => {
            let dir = flag("--dir")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(".homestead"));
            let data_dir = dir.join("data");
            std::fs::create_dir_all(&data_dir).unwrap_or_else(|e| fail(e));
            let db = flag("--db").unwrap_or_else(|| {
                data_dir
                    .join("homestead.db")
                    .to_string_lossy()
                    .into_owned()
            });

            // Auto-bootstrap a local dev superuser so first-run requires zero copy-pasting.
            {
                let db_cfg = homestead_core::DatabaseConfig::from_env_with_overrides(
                PathBuf::from(&db),
                homestead_core::DatabaseEnvOverrides {
                    url: flag("--database-url"),
                },
            )
            .unwrap_or_else(|e| fail(format!("invalid database config: {e}")));
            let db_backend = db_cfg
                .build()
                .await
                .unwrap_or_else(|e| fail(format!("failed to initialize database backend: {e}")));
            let store = homestead_core::Store::open_with_db(
                db_backend,
                PathBuf::from(format!("{db}.files")),
            )
            .unwrap_or_else(|e| fail(e));
                if store.needs_setup().unwrap_or(true) {
                    let su = store
                        .upsert_superuser(
                            "dev@localhost",
                            "homestead-dev-local",
                            Some("Local Dev"),
                            "dev",
                        )
                        .unwrap_or_else(|e| fail(format!("dev superuser bootstrap failed: {e}")));
                    println!(
                        "Dev superuser ready: {} (password: homestead-dev-local)",
                        su.email
                    );
                }
            }

            let mut public_site = flag("--public-dir").map(|p| {
                let path = PathBuf::from(&p);
                if !path.is_dir() {
                    fail(format!("--public-dir is not a directory: {p}"));
                }
                homestead_server::StaticSiteConfig::new(path)
                    .with_spa_fallback(!has("--no-spa-fallback"))
            });

            // Auto-apply ./homestead.yaml (or .yml/.json) if present in cwd.
            let manifest_file = blueprints::find_manifest_file(std::path::Path::new(".")).ok();
            let mut active_blueprint_id: Option<String> = None;
            let mut active_blueprint_mount: Option<String> = None;
            if let Some(mpath) = &manifest_file {
                let loaded = blueprints::load_blueprint(
                    &mpath.to_string_lossy(),
                    &dir.join("blueprints"),
                )
                .unwrap_or_else(|e| fail(e));
                let opts = homestead_core::PlanOptions {
                    adopt: true,
                    force_conflicts: true,
                    allow_security_changes: true,
                    source: loaded.source.clone(),
                    resolved_site_dir: loaded
                        .resolved_site_dir
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned()),
                    ..Default::default()
                };
                let db_cfg = homestead_core::DatabaseConfig::from_env_with_overrides(
                PathBuf::from(&db),
                homestead_core::DatabaseEnvOverrides {
                    url: flag("--database-url"),
                },
            )
            .unwrap_or_else(|e| fail(format!("invalid database config: {e}")));
            let db_backend = db_cfg
                .build()
                .await
                .unwrap_or_else(|e| fail(format!("failed to initialize database backend: {e}")));
            let store = homestead_core::Store::open_with_db(
                db_backend,
                PathBuf::from(format!("{db}.files")),
            )
            .unwrap_or_else(|e| fail(e));
                let applied = store
                    .apply_blueprint(&loaded.manifest, &opts, "dev")
                    .unwrap_or_else(|e| fail(e));
                blueprints::print_plan(&applied.plan);
                blueprints::print_minted_credentials(&applied.minted_credentials);
                active_blueprint_id = Some(applied.blueprint.id.clone());
                active_blueprint_mount = Some(applied.blueprint.site_mount.clone());
                if public_site.is_none() && applied.blueprint.site_mount == "root" {
                    if let Some(d) = &applied.blueprint.site_dir {
                        public_site = Some(
                            homestead_server::StaticSiteConfig::new(d)
                                .with_spa_fallback(applied.blueprint.site_spa_fallback)
                                .with_blueprint_id(applied.blueprint.id.clone()),
                        );
                    }
                }
            }

            let typegen_out = flag("--typegen").map(PathBuf::from);
            let write_types = |db_path: &str, out_path: &PathBuf| {
                if let Ok(st) = homestead_core::Store::open(db_path) {
                    if let Ok(colls) = st.collections() {
                        let dts = homestead_server::console::sdk_typescript(&colls);
                        if let Some(parent) = out_path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if let Err(e) = std::fs::write(out_path, dts) {
                            eprintln!("typegen warning: {e}");
                        }
                    }
                }
            };
            if let Some(out) = &typegen_out {
                write_types(&db, out);
                println!("Generated TypeScript types -> {}", out.display());
            }

            let port: u16 = flag("--port")
                .and_then(|p| p.parse().ok())
                .unwrap_or(8787);
            let listen = flag("--listen").unwrap_or_else(|| format!("127.0.0.1:{port}"));
            let origin = flag("--origin").unwrap_or_else(|| format!("http://localhost:{port}"));

            let listener = tokio::net::TcpListener::bind(&listen)
                .await
                .unwrap_or_else(|e| fail(format!("could not listen on {listen}: {e}")));
            let running = homestead_server::serve::start_homestead_with_site(
                &db,
                listener,
                &origin,
                public_site.clone(),
            )
            .await
            .unwrap_or_else(|e| fail(e));

            // Hot-reload homestead.yaml on file changes (non-destructive for non-empty collections).
            if let Some(watch_path) = manifest_file {
                let db_clone = db.clone();
                let cache_clone = dir.join("blueprints");
                let tg_clone = typegen_out.clone();
                tokio::spawn(async move {
                    let mut last_mtime = std::fs::metadata(&watch_path)
                        .and_then(|m| m.modified())
                        .ok();
                    loop {
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        let cur_mtime = std::fs::metadata(&watch_path)
                            .and_then(|m| m.modified())
                            .ok();
                        if cur_mtime.is_some() && cur_mtime != last_mtime {
                            last_mtime = cur_mtime;
                            match blueprints::load_blueprint(&watch_path.to_string_lossy(), &cache_clone) {
                                Ok(loaded) => {
                                    let opts = homestead_core::PlanOptions {
                                        adopt: true,
                                        force_conflicts: true,
                                        allow_security_changes: true,
                                        source: loaded.source.clone(),
                                        resolved_site_dir: loaded
                                            .resolved_site_dir
                                            .as_ref()
                                            .map(|p| p.to_string_lossy().into_owned()),
                                        ..Default::default()
                                    };
                                    match homestead_core::Store::open(&db_clone)
                                        .and_then(|st| st.apply_blueprint(&loaded.manifest, &opts, "dev"))
                                    {
                                        Ok(applied) => {
                                            println!(
                                                "\n[dev] Hot-applied {}",
                                                watch_path.display()
                                            );
                                            blueprints::print_plan(&applied.plan);
                                            if let Some(out) = &tg_clone {
                                                if let Ok(st) =
                                                    homestead_core::Store::open(&db_clone)
                                                {
                                                    if let Ok(colls) = st.collections() {
                                                        let dts = homestead_server::console::sdk_typescript(&colls);
                                                        let _ = std::fs::write(out, dts);
                                                    }
                                                }
                                            }
                                        }
                                        Err(e) => eprintln!("[dev] Reload blocked: {e}"),
                                    }
                                }
                                Err(e) => eprintln!("[dev] Invalid manifest: {e}"),
                            }
                        }
                    }
                });
            }

            let console_url = running.console_url();
            println!("\nHomestead dev server running!");
            let mut primary_url = console_url.clone();
            if public_site.is_some() {
                primary_url = format!("{}/", running.local);
                println!("  App UI:   {primary_url}");
            } else if let (Some(pid), Some(mount)) = (&active_blueprint_id, &active_blueprint_mount) {
                if mount == "app" {
                    let sub_url =
                        format!("http://{pid}.apps.localhost:{}/", running.addr.port());
                    primary_url = sub_url.clone();
                    println!("  App UI:   {sub_url} (or {}/apps/{pid}/)", running.local);
                }
            }
            println!("  Data UI:  {console_url}");
            println!("  AEP API:  {}/v1/", running.local);
            println!("  MCP:      {}/mcp", running.local);
            println!("  Database: {db}");
            if has("--open") {
                open_browser(&primary_url);
            }
            println!("\nWatching for changes. Press Ctrl-C to stop.");
            wait_and_shutdown(running).await;
        }
        "apply" => {
            let c = client();
            let target = flag("-f")
                .or_else(|| flag("--file"))
                .or_else(|| positional.get(1).map(|s| (*s).clone()))
                .unwrap_or_else(|| ".".to_string());
            let cache_dir = default_dir().join("blueprints");
            std::fs::create_dir_all(&cache_dir).unwrap_or_else(|e| fail(e));
            let loaded = blueprints::load_blueprint(&target, &cache_dir).unwrap_or_else(|e| fail(e));
            let mount_override = flag("--mount")
                .map(|m| homestead_core::SiteMount::parse(&m).unwrap_or_else(|e| fail(e)));
            let opts = homestead_core::PlanOptions {
                adopt: has("--adopt"),
                force_conflicts: has("--force-conflicts"),
                allow_breaking: has("--allow-breaking"),
                allow_security_changes: has("--allow-security-changes"),
                prune: has("--prune"),
                force_delete_data: has("--force-delete-data"),
                reset_seed: has("--reset-seed"),
                mount_override,
                source: loaded.source.clone(),
                resolved_site_dir: loaded
                    .resolved_site_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
            };

            let req_body = json!({
                "manifest": loaded.raw_manifest,
                "options": opts,
            });
            let plan_val = c
                .call("POST", "v1/blueprints:plan", Some(&req_body))
                .unwrap_or_else(|e| fail(e));
            let plan: homestead_core::BlueprintPlan = serde_json::from_value(plan_val.clone())
                .unwrap_or_else(|e| fail(format!("invalid plan response: {e}")));

            if has("--dry-run") {
                if has("--json") {
                    println!("{}", serde_json::to_string_pretty(&plan_val).unwrap_or_default());
                } else {
                    blueprints::print_plan(&plan);
                }
                if plan.has_blocking_conflicts() {
                    std::process::exit(1);
                }
                return;
            }

            if !has("--json") {
                blueprints::print_plan(&plan);
            }
            if plan.has_blocking_conflicts() {
                if has("--json") {
                    println!("{}", serde_json::to_string_pretty(&plan_val).unwrap_or_default());
                }
                fail(format!(
                    "{} conflict(s) detected; no changes were written",
                    plan.conflicts.len()
                ));
            }

            let needs_confirm = loaded.is_remote
                || !plan.external_webhooks.is_empty()
                || !plan.security_warnings.is_empty()
                || has("--force-delete-data");
            if needs_confirm
                && !has("--yes")
                && !has("--json")
                && !blueprints::confirm_prompt(&format!("Apply blueprint \"{}\"?", plan.blueprint_id))
            {
                println!("Cancelled.");
                return;
            }

            let applied_val = c
                .call("POST", "v1/blueprints:apply", Some(&req_body))
                .unwrap_or_else(|e| fail(e));
            if has("--json") {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&applied_val).unwrap_or_default()
                );
            } else {
                let applied: homestead_core::ApplyBlueprintResult =
                    serde_json::from_value(applied_val).unwrap_or_else(|e| fail(e.to_string()));
                blueprints::print_minted_credentials(&applied.minted_credentials);
                println!("\nApplied blueprint \"{}\".", applied.blueprint.id);
            }
        }
        "export" => {
            let c = client();
            let mut q = Vec::new();
            if let Some(pid) = flag("--blueprint-id") {
                q.push(format!("blueprint_id={}", client::encode_query_value(&pid)));
            }
            if has("--include-seed") {
                q.push("include_seed=true".to_string());
            }
            if has("--json") {
                q.push("format=json".to_string());
            }
            let path = if q.is_empty() {
                "v1/blueprints:export".to_string()
            } else {
                format!("v1/blueprints:export?{}", q.join("&"))
            };
            let content = c.call_text("GET", &path).unwrap_or_else(|e| fail(e));
            if let Some(out) = flag("-o").or_else(|| flag("--out")) {
                std::fs::write(&out, &content).unwrap_or_else(|e| fail(e));
                println!("Exported manifest -> {out}");
            } else {
                print!("{content}");
            }
        }
        "blueprint" => {
            let c = client();
            match positional.get(1).map(|s| s.as_str()) {
                Some("list") | None => {
                    let res = c.call("GET", "v1/blueprints", None).unwrap_or_else(|e| fail(e));
                    if has("--json") {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        let list = res["results"].as_array().cloned().unwrap_or_default();
                        if list.is_empty() {
                            println!("No blueprints installed.");
                        }
                        for p in list {
                            println!(
                                "{}\t{}\t{}\t{}",
                                p["id"].as_str().unwrap_or(""),
                                p["version"].as_str().unwrap_or(""),
                                p["site_mount"].as_str().unwrap_or("-"),
                                p["source"].as_str().unwrap_or(""),
                            );
                        }
                    }
                }
                Some("info") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead blueprint info <id>"));
                    let res = c
                        .call("GET", &format!("v1/blueprints/{id}"), None)
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("detach") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead blueprint detach <id> <resource>"));
                    let resource = positional
                        .get(3)
                        .unwrap_or_else(|| fail("usage: homestead blueprint detach <id> <resource>"));
                    let res = c
                        .call(
                            "POST",
                            &format!("v1/blueprints/{id}:detach"),
                            Some(&json!({ "resource": resource })),
                        )
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some("remove") | Some("delete") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead blueprint remove <id> [--prune] [--force-delete-data]"));
                    let mut q = Vec::new();
                    if has("--prune") {
                        q.push("prune=true");
                    }
                    if has("--force-delete-data") {
                        q.push("force_delete_data=true");
                    }
                    let path = if q.is_empty() {
                        format!("v1/blueprints/{id}")
                    } else {
                        format!("v1/blueprints/{id}?{}", q.join("&"))
                    };
                    let res = c.call("DELETE", &path, None).unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                }
                Some(other) => fail(format!("unknown blueprint subcommand \"{other}\"")),
            }
        }
        other => fail(format!("unknown command \"{other}\"; run `homestead --help`")),
    }
}

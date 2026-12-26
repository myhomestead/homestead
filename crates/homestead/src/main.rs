mod client;

use std::path::PathBuf;

use client::{load_config, save_config, Client, Config};
use serde_json::{json, Value};

const HELP: &str = "homestead: single-binary AI-native AEP backend (SQLite + Data UI + OpenAPI + MCP + AI)

Server & Auth:
  homestead serve [--dir <path>] [--db <path>] [--listen <addr>] [--origin <url>] [--port <n>] [--open]
  homestead superuser create --email <email> --password <pw> [--name <display_name>] [--dir <path>] [--db <path>]
  homestead superuser upsert --email <email> --password <pw> [--name <display_name>] [--dir <path>] [--db <path>]
  homestead superuser list [--dir <path>] [--db <path>] [--json]
  homestead superuser delete <email-or-id> [--dir <path>] [--db <path>]
  homestead status [--json]
  homestead login --hub <url> (--token <token> | --email <email> --password <pw> [--user] | --device [--scopes <s1,s2>] [--name <label>] [--ttl <secs>])
  homestead mcp

Collections & Data:
  homestead collections [--json]
  homestead collection create <name> --fields <json> [--parent <parent>] [--type-name <singular>] [--prefix <xx>] [--description <text>]
  homestead collection update <name> [--fields <json>] [--type-name <singular>] [--description <text>]
  homestead collection delete <name> [--force]
  homestead query <collection> [--parent <parent>] [--filter <cel>] [--order-by <field>] [--limit <n>] [--json]
  homestead search <query> [--collection <name>] [--filter <cel>] [--mode auto|hybrid|fts|semantic] [--fields <f1,f2>] [--recency-boost] [--limit <n>] [--json]
  homestead search reindex [--collection <name>] [--force]

Client SDK & OpenAPI:
  homestead typegen [--out <file>]
  homestead openapi [--out <file>]
  homestead token create <id> [--name <display_name>] [--kind app|agent] --scopes <s1,s2>
  homestead token undo <id> [--since <iso>]

Lifecycle Hooks, Actions & Workers:
  homestead worker create [<id>] [--name <display_name>] [--description <text>]
  homestead worker list [--json]
  homestead worker rotate-token <id>
  homestead worker delete <id>
  homestead hook create --collection <name> --event <ev> (--worker <id> | --url <url>) [--id <id>] [--priority <n>] [--secret <sec>] [--filter-cel <cel>] [--failure-policy fail_closed|fail_open] [--token-mode none|scoped|delegated_actor] [--scopes <s1,s2>]
  homestead hook list [--collection <name>] [--event <ev>] [--json]
  homestead hook enable <id> | disable <id> | delete <id>
  homestead action create --name <name> --scope collection|record|global [--collection <name>] (--worker <id> | --url <url>) [--id <id>] [--mode sync|async] [--allow-cel <cel>] [--require-proposal-cel <cel>] [--input-schema <json>] [--description <text>]
  homestead action list [--collection <name>] [--json]
  homestead action invoke (<id> | <collection>:<name> | <collection>/<id>:<name>) [--input <json>]
  homestead action delete <id>
  homestead invocation list [--status <st>] [--worker <id>] [--collection <name>] [--limit <n>] [--json]
  homestead invocation get <id>
  homestead invocation replay <id>

Proposals:
  homestead proposal list [--status <pending|approved|rejected|cancelled|expired>] [--limit <n>] [--json]
  homestead proposal get <id> [--json]
  homestead proposal approve <id> [--note <text>] [--force] [--json]
  homestead proposal reject <id> [--reason <text>] [--json]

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

            let listener = tokio::net::TcpListener::bind(&listen)
                .await
                .unwrap_or_else(|e| fail(format!("could not listen on {listen}: {e}")));
            if let (Ok(env_email), Ok(env_pw)) = (
                std::env::var("HOMESTEAD_SUPERUSER_EMAIL"),
                std::env::var("HOMESTEAD_SUPERUSER_PASSWORD"),
            ) {
                if !env_email.trim().is_empty() && !env_pw.is_empty() {
                    let store = homestead_core::Store::open(&db).unwrap_or_else(|e| fail(e));
                    let su = store
                        .upsert_superuser(env_email.trim(), &env_pw, None, "env")
                        .unwrap_or_else(|e| fail(format!("superuser env bootstrap failed: {e}")));
                    println!("Superuser ready: {} ({})", su.email, su.path);
                }
            }
            let running = homestead_server::serve::start_homestead(&db, listener, &origin)
                .await
                .unwrap_or_else(|e| fail(e));

            let console_url = running.console_url();
            println!("Homestead is running!");
            println!("  Data UI:  {console_url}");
            println!("  AEP API:  {}/v1/", running.local);
            println!("  OpenAPI:  {}/v1/openapi.json", running.local);
            println!("  MCP:      {}/mcp", running.local);
            println!("  Database: {db}");
            if let Some(code) = &running.setup_code {
                println!("  Setup code: {code}");
            }
            if has("--open") {
                open_browser(&console_url);
            }
            println!("\nPress Ctrl-C to stop.");
            let _ = tokio::signal::ctrl_c().await;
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
            let store = homestead_core::Store::open(&db).unwrap_or_else(|e| fail(e));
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
                Some("undo") => {
                    let id = positional
                        .get(2)
                        .unwrap_or_else(|| fail("usage: homestead token undo <id> [--since <iso>]"));
                    let report = client::undo_app_changes(&client(), id, flag("--since").as_deref())
                        .unwrap_or_else(|e| fail(e));
                    println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
                }
                _ => fail("usage: homestead token <create|undo> <id> ..."),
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
                    let transport = if worker_id.is_some() {
                        "pull"
                    } else if http_url.is_some() {
                        "http"
                    } else {
                        fail("either --worker <id> or --url <url> is required")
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
                    let transport = if worker_id.is_some() {
                        "pull"
                    } else if http_url.is_some() {
                        "http"
                    } else {
                        fail("either --worker <id> or --url <url> is required")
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
                Some(other) => fail(format!("unknown proposal subcommand \"{other}\"")),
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
        other => fail(format!("unknown command \"{other}\"; run `homestead --help`")),
    }
}

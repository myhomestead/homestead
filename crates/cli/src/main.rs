use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use homestead_cli::*;
use serde_json::Value;

const HELP: &str = "homestead: make, try and ship Homestead apps

  homestead login --hub <url> [--token <token>]
  homestead new <id> [--template react] [--from documents | grocery-list | people | receipt-tagger | receipts | recipes]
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
                    | "--kind"
            ) {
                skip = true;
                continue;
            }
            if !a.starts_with("--") {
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

    match positional.first().map(|s| s.as_str()) {
        Some("login") => {
            let Some(hub) = flag("--hub").or_else(|| load_config().ok().map(|c| c.hub)) else {
                fail("login needs --hub, your Homestead's address");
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
        Some("new") => {
            let id = positional
                .get(1)
                .unwrap_or_else(|| fail("new needs an id, like chores"));
            let root = if flag("--kind").as_deref() == Some("source") {
                homestead_cli::new_source(&PathBuf::from("."), id)
            } else {
                match (flag("--from"), flag("--template")) {
                    (Some(example), _) => new_from_example(&PathBuf::from("."), id, &example),
                    (None, Some(t)) if t == "react" => new_react_app(&PathBuf::from("."), id),
                    (None, Some(other)) => {
                        fail(format!("unknown template \"{other}\"; supported: react"))
                    }
                    (None, None) => new_app(&PathBuf::from("."), id),
                }
            }
            .unwrap_or_else(|e| fail(e));
            println!("Made {}. Next: cd {id} && homestead validate", root.display());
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
                        let preview_url = c
                            .call(
                                "POST",
                                &format!("v1/sandboxes/{}:previewUrl", state.sandbox),
                                Some(&serde_json::json!({ "app": state.app })),
                            )
                            .ok()
                            .and_then(|v| v["url"].as_str().map(str::to_string))
                            .unwrap_or_else(|| {
                                let host = c.base.split("://").nth(1).unwrap_or(&c.base);
                                let scheme = c.base.split("://").next().unwrap_or("http");
                                format!("{scheme}://{}--{}.apps.{host}/", state.app, state.sandbox)
                            });
                        println!(
                            "Installed {} {} in sandbox {}. Preview: {preview_url}",
                            app["id"].as_str().unwrap_or("?"),
                            app["version"].as_str().unwrap_or("?"),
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
            match deploy_preview(&c, &d) {
                Ok(preview) => {
                    println!(
                        "{} {} (installed: {}). It will be allowed to:",
                        preview["display_name"].as_str().unwrap_or("?"),
                        preview["version"].as_str().unwrap_or("?"),
                        preview["current_version"].as_str().unwrap_or("none")
                    );
                    for line in preview["permissions"].as_array().into_iter().flatten() {
                        println!("  • {}", line.as_str().unwrap_or(""));
                    }
                }
                Err(e) if e.starts_with("403") => {
                    let files = read_bundle(&d).unwrap_or_else(|err| fail(err));
                    let summary = validate(&files).unwrap_or_else(|err| fail(err));
                    println!("Will submit an install proposal for admin approval:");
                    for line in summary {
                        println!("  • {line}");
                    }
                }
                Err(e) => fail(e),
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
            let out = deploy(&c, &d).unwrap_or_else(|e| fail(e));
            if let Some(p) = out.get("proposed") {
                println!(
                    "Proposed as {}. An admin needs to approve it.",
                    p["path"].as_str().unwrap_or("?")
                );
            } else {
                println!("Installed.");
            }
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
                    let out_path = homestead_cli::registry::build_registry_index(&reg_dir)
                        .unwrap_or_else(|e| fail(e));
                    println!("Wrote {}.", out_path.display());
                }
                _ => fail("registry subcommand must be `validate` or `build-index`"),
            }
        }
        Some("publish") => {
            let github = flag("--github")
                .unwrap_or_else(|| fail("publish needs --github <owner/repo>"));
            let commit = flag("--commit")
                .unwrap_or_else(|| fail("publish needs --commit <40-char-sha>"));
            let opts = homestead_cli::registry::PublishOptions {
                github,
                commit,
                category: flag("--category"),
                author: flag("--author"),
                summary: flag("--summary"),
                path: flag("--path"),
            };
            let out = homestead_cli::registry::publish_bundle(&dir(1), &opts)
                .unwrap_or_else(|e| fail(e));
            for note in &out.notes {
                eprintln!("steward [{}]: {}", note.level, note.message);
            }
            if let Some(out_file) = flag("--out") {
                let path = PathBuf::from(&out_file);
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent).unwrap_or_else(|e| fail(e));
                    }
                }
                std::fs::write(&path, &out.json).unwrap_or_else(|e| fail(e));
                eprintln!("Wrote {}.", path.display());
            } else {
                print!("{}", out.json);
            }
        }
        _ => print!("{HELP}"),
    }
}

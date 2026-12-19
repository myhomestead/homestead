use std::path::PathBuf;

use homestead_cli::*;
use homestead_core::Store;
use homestead_apps::{Config, Hub};
use serde_json::json;

async fn start_hub() -> (String, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://localhost:{}", addr.port());
    let store = Store::open_in_memory().unwrap();
    let admin = store
        .complete_setup("Test Homestead", "alex", "Alex")
        .unwrap()
        .token;
    let test_types: Vec<homestead_core::Collection> = serde_json::from_value(json!([
        {
            "name": "places",
            "type_name": "place",
            "id_prefix": "pl",
            "fields": [
                {"name": "display_name", "kind": "string", "required": true},
                {"name": "address", "kind": "string"}
            ]
        },
        {
            "name": "events",
            "type_name": "event",
            "id_prefix": "ev",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "start_time", "kind": "timestamp", "required": true},
                {"name": "end_time", "kind": "timestamp"},
                {"name": "place", "kind": "reference", "collection": "places"},
                {"name": "attendees", "kind": "array", "of": {"kind": "reference", "collection": "people"}}
            ]
        }
    ]))
    .unwrap();
    store
        .register_collections(&test_types, "people/alex")
        .unwrap();
    let hub = Hub::new(
        store,
        Config {
            origin: origin.clone(),
            setup_code: None,
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let router = homestead_apps::router(hub);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (format!("http://127.0.0.1:{}", addr.port()), admin)
}

fn temp_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("homestead-cli-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[tokio::test(flavor = "multi_thread")]
async fn new_dev_run_and_deploy() {
    let (hub, admin) = start_hub().await;
    tokio::task::spawn_blocking(move || {
        let dir = temp_dir();
        let app = new_app(&dir, "family-chores").unwrap();
        assert!(new_app(&dir, "family-chores").is_err(), "won't overwrite");
        assert!(new_app(&dir, "Bad_Id").is_err());

        let agents = std::fs::read_to_string(app.join("AGENTS.md")).unwrap();
        assert!(agents.contains("homestead dev") && agents.contains("## Rules for clean, safe apps"));
        assert!(agents.contains("## Patterns") && !agents.contains("## Before you deploy"));
        assert_eq!(std::fs::read_to_string(app.join("CLAUDE.md")).unwrap(), "@AGENTS.md\n");

        let files = read_bundle(&app).unwrap();
        assert!(files.contains_key("handlers/hello.js"));
        assert!(app.join(".gitignore").exists());
        assert!(!files.contains_key(".gitignore"), "dotfiles stay out of the bundle");
        assert!(!files.contains_key("AGENTS.md") && !files.contains_key("CLAUDE.md"), "agent notes stay out of the bundle");

        // Starting from an example renames it, fields and all.
        let cloned = new_from_example(&dir, "pantry-list", "grocery-list").unwrap();
        let bundle = read_bundle(&cloned).unwrap();
        let manifest = String::from_utf8(bundle["manifest.json"].clone()).unwrap();
        assert!(manifest.contains("\"pantry-list\""));
        assert!(validate(&bundle).is_ok());
        assert!(new_from_example(&dir, "x-app", "nope").is_err());
        let summary = validate(&files).unwrap();
        assert_eq!(summary[0], "Read and change items");

        let client = Client::new(&hub, &admin);
        let (state, installed) = dev_install(&client, &app).unwrap();
        assert_eq!(installed["version"], "0.1.1001");
        let (again, installed) = dev_install(&client, &app).unwrap();
        assert_eq!(again.sandbox, state.sandbox, "reuses the sandbox");
        assert_eq!(installed["version"], "0.1.1002");

        let run = dev_run(&client, &app, "hello", json!(null)).unwrap();
        assert_eq!(run["status"], "succeeded", "{run}");
        assert!(!run["result"]["items"].as_array().unwrap().is_empty(), "starter items: {run}");

        let preview = deploy_preview(&client, &app).unwrap();
        assert_eq!(preview["version"], "0.1.0");
        let out = deploy(&client, &app).unwrap();
        assert_eq!(out["installed"]["version"], "0.1.0");

        std::fs::write(app.join("manifest.json"), "{}").unwrap();
        assert!(dev_install(&client, &app).is_err());
        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn login_signs_in_through_the_browser_and_renews() {
    let (hub, admin) = start_hub().await;
    let dir = std::env::temp_dir().join(format!("hs-login-{}", std::process::id()));
    tokio::task::spawn_blocking(move || {
        std::env::set_var("HOMESTEAD_CONFIG_DIR", &dir);
        let approver = Client::new(&hub, &admin);
        let base = hub.clone();
        // A stand-in browser: follows the authorize link, approves as the
        // admin would on the console page, then lands on the redirect.
        let config = oauth::login(&hub, move |url| {
            let url = url.to_string();
            std::thread::spawn(move || {
                let agent = ureq::AgentBuilder::new().redirects(0).build();
                let res = agent.get(&url).call().unwrap();
                let location = res.header("location").unwrap().to_string();
                let id = location.rsplit('/').next().unwrap();
                assert!(
                    location.starts_with(&format!("{base}/#/authorize/")),
                    "{location}"
                );
                let r = approver
                    .call(
                        "POST",
                        &format!("v1/oauth-requests/{id}:approve"),
                        Some(&json!({})),
                    )
                    .unwrap();
                ureq::get(r["redirect_uri"].as_str().unwrap())
                    .call()
                    .unwrap();
            });
        })
        .unwrap();
        assert!(config.token.starts_with("hso_"), "{}", config.token);
        assert!(config.refresh_token.is_some());
        save_config(&config).unwrap();

        let client = Client::from_config(load_config().unwrap());
        client.call("GET", "v1/types", None).unwrap();

        // Once its access token is no longer good, the CLI renews and saves.
        let mut stale = load_config().unwrap();
        stale.token = "hso_expired".into();
        save_config(&stale).unwrap();
        let client = Client::from_config(load_config().unwrap());
        client.call("GET", "v1/types", None).unwrap();
        let saved = load_config().unwrap();
        assert_ne!(saved.token, "hso_expired");
        assert_ne!(saved.refresh_token, config.refresh_token, "rotated");
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

#[test]
fn registry_validate_checks_repo_and_catches_tampering_policy_and_stale_index() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let repo_registry = repo_root.join("registry");

    // 1. Live repository registry validates cleanly.
    let report = homestead_cli::registry::validate_registry(&repo_registry).unwrap();
    assert_eq!(report.apps_checked, 5);
    assert_eq!(report.advisories_checked, 0);

    // 2. Build a temporary sandbox registry to test failure paths cleanly.
    let tmp = temp_dir();
    let reg_dir = tmp.join("registry");
    let apps_dir = reg_dir.join("apps");
    let example_dir = tmp.join("examples").join("mini-list");
    std::fs::create_dir_all(&apps_dir).unwrap();
    std::fs::create_dir_all(&example_dir).unwrap();

    let manifest_json = serde_json::to_string_pretty(&json!({
        "manifest_version": 1,
        "id": "mini-list",
        "display_name": "Mini List",
        "version": "1.0.0",
        "description": "A tiny shared list.",
        "schema_version": 1,
        "collections": [{
            "name": "mini_items",
            "type_name": "mini_item",
            "id_prefix": "mi",
            "fields": [{"name": "title", "kind": "string", "required": true}]
        }],
        "permissions": ["mini_items:write"],
        "pages": {"entry": "index.html"}
    }))
    .unwrap();
    std::fs::write(example_dir.join("manifest.json"), &manifest_json).unwrap();
    std::fs::write(example_dir.join("index.html"), "<h1>Mini List</h1>").unwrap();

    let files = read_bundle(&example_dir).unwrap();
    let exact_sha = homestead_core::steward::bundle_sha256(&files);

    let valid_entry = json!({
        "id": "mini-list",
        "kind": "bundle",
        "display_name": "Mini List",
        "summary": "A tiny shared list.",
        "author": "homestead",
        "category": "household",
        "tags": ["list"],
        "version": "1.0.0",
        "source": {
            "github": "myhomestead/homestead",
            "path": "examples/mini-list"
        },
        "bundle_sha256": exact_sha,
        "permissions": ["mini_items:write"],
        "collections": ["mini_items"]
    });
    std::fs::write(
        apps_dir.join("mini-list.json"),
        serde_json::to_string_pretty(&valid_entry).unwrap(),
    )
    .unwrap();
    std::fs::write(reg_dir.join("advisories.json"), "{\n  \"advisories\": []\n}\n").unwrap();

    // Missing index.json fails.
    assert!(homestead_cli::registry::validate_registry(&reg_dir).is_err());

    // Building index makes validation pass.
    homestead_cli::registry::build_registry_index(&reg_dir).unwrap();
    let ok = homestead_cli::registry::validate_registry(&reg_dir).unwrap();
    assert_eq!(ok.apps_checked, 1);

    // Stale index.json fails.
    std::fs::write(reg_dir.join("index.json"), "{\"apps\":[],\"advisories\":[]}\n").unwrap();
    let stale_err = homestead_cli::registry::validate_registry(&reg_dir).unwrap_err();
    assert!(stale_err.contains("out of date"), "{stale_err}");

    // Tampered bundle_sha256 fails.
    let mut bad_sha = valid_entry.clone();
    bad_sha["bundle_sha256"] = json!("0000000000000000000000000000000000000000000000000000000000000000");
    std::fs::write(
        apps_dir.join("mini-list.json"),
        serde_json::to_string_pretty(&bad_sha).unwrap(),
    )
    .unwrap();
    let sha_err = homestead_cli::registry::validate_registry(&reg_dir).unwrap_err();
    assert!(sha_err.contains("bundle_sha256 mismatch"), "{sha_err}");

    // Forbidden trust/verified badge field fails.
    let mut bad_badge = valid_entry.clone();
    bad_badge["verified"] = json!(true);
    std::fs::write(
        apps_dir.join("mini-list.json"),
        serde_json::to_string_pretty(&bad_badge).unwrap(),
    )
    .unwrap();
    let badge_err = homestead_cli::registry::validate_registry(&reg_dir).unwrap_err();
    assert!(badge_err.contains("verified"), "{badge_err}");

    // Policy violation (`people:write`) fails even for external entries.
    std::fs::write(
        apps_dir.join("mini-list.json"),
        serde_json::to_string_pretty(&valid_entry).unwrap(),
    )
    .unwrap();
    let bad_policy = json!({
        "id": "bad-policy",
        "kind": "bundle",
        "display_name": "Bad Policy",
        "summary": "Requests forbidden scope.",
        "author": "eve",
        "category": "household",
        "tags": [],
        "version": "1.0.0",
        "source": {
            "github": "eve/bad-app",
            "commit": "abcdef0123456789abcdef0123456789abcdef01",
            "path": "."
        },
        "bundle_sha256": exact_sha,
        "permissions": ["people:write"],
        "collections": []
    });
    std::fs::write(
        apps_dir.join("bad-policy.json"),
        serde_json::to_string_pretty(&bad_policy).unwrap(),
    )
    .unwrap();
    let policy_err = homestead_cli::registry::validate_registry(&reg_dir).unwrap_err();
    assert!(policy_err.contains("people:write"), "{policy_err}");

    // External bundle missing 40-char commit SHA fails.
    let missing_commit = json!({
        "id": "bad-policy",
        "kind": "bundle",
        "display_name": "Missing Commit",
        "summary": "No commit SHA.",
        "author": "eve",
        "category": "household",
        "tags": [],
        "version": "1.0.0",
        "source": {
            "github": "eve/bad-app",
            "path": "."
        },
        "bundle_sha256": exact_sha,
        "permissions": ["notes:write"],
        "collections": ["notes"]
    });
    std::fs::write(
        apps_dir.join("bad-policy.json"),
        serde_json::to_string_pretty(&missing_commit).unwrap(),
    )
    .unwrap();
    let commit_err = homestead_cli::registry::validate_registry(&reg_dir).unwrap_err();
    assert!(commit_err.contains("40-character commit SHA"), "{commit_err}");

    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn publish_generates_valid_registry_entry_with_exact_sha256() {
    let dir = temp_dir();
    let app_dir = new_from_example(&dir, "pantry-list", "grocery-list").unwrap();
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let out = homestead_cli::registry::publish_bundle(
        &app_dir,
        &homestead_cli::registry::PublishOptions {
            github: "alice/pantry-list".into(),
            commit: commit.into(),
            category: Some("kitchen".into()),
            author: Some("alice".into()),
            summary: None,
            path: None,
        },
    )
    .unwrap();

    let files = read_bundle(&app_dir).unwrap();
    let expected_sha = homestead_core::steward::bundle_sha256(&files);
    assert_eq!(out.entry.id, "pantry-list");
    assert_eq!(out.entry.kind, "bundle");
    assert_eq!(out.entry.author, "alice");
    assert_eq!(out.entry.category, "kitchen");
    assert_eq!(out.entry.bundle_sha256.as_deref(), Some(expected_sha.as_str()));
    assert_eq!(
        out.entry.source.as_ref().unwrap().commit.as_deref(),
        Some(commit)
    );
    homestead_core::registry::validate_entry(&out.entry).unwrap();
    homestead_core::registry::validate_bundle_against_entry(&out.entry, &files).unwrap();

    // Policy-violating bundle is rejected by publish.
    let bad_manifest = std::fs::read_to_string(app_dir.join("manifest.json"))
        .unwrap()
        .replace(
            "\"grocery_items:write\"",
            "\"grocery_items:write\", \"people:write\"",
        );
    std::fs::write(app_dir.join("manifest.json"), bad_manifest).unwrap();
    let err = homestead_cli::registry::publish_bundle(
        &app_dir,
        &homestead_cli::registry::PublishOptions {
            github: "alice/pantry-list".into(),
            commit: commit.into(),
            category: None,
            author: None,
            summary: None,
            path: None,
        },
    )
    .unwrap_err();
    assert!(err.contains("people:write"), "{err}");

    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn cli_ops_cover_status_apps_pull_invite_search_and_query() {
    let (hub, admin) = start_hub().await;
    tokio::task::spawn_blocking(move || {
        let c = Client::new(&hub, &admin);
        let dir = temp_dir();

        // 1. Install a starter app via registry and verify status/apps/collections.
        let installed_app =
            homestead_cli::ops::install_registry_app(&c, "grocery-list").unwrap();
        assert_eq!(installed_app["id"], "grocery-list");

        let (installed, _reg) = homestead_cli::ops::list_apps(&c).unwrap();
        assert!(installed.iter().any(|a| a["id"] == "grocery-list"));

        let snap = homestead_cli::ops::status_snapshot(&c).unwrap();
        assert_eq!(snap["homestead"]["display_name"], "Test Homestead");
        assert_eq!(snap["stats"]["apps"], 1);

        let colls = homestead_cli::ops::list_collections(&c).unwrap();
        assert!(colls["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "grocery_items"));

        // 2. Seed sample data via API, then query & search through CLI ops.
        let seeded = c
            .call("POST", "v1/homestead:seedSampleData", Some(&json!({})))
            .unwrap();
        assert!(seeded["count"].as_u64().unwrap() >= 5);

        let rows = homestead_cli::ops::query_collection(
            &c,
            "grocery_items",
            Some("checked == false"),
            Some("item"),
            20,
        )
        .unwrap();
        assert!(rows["results"].as_array().unwrap().len() >= 3);

        let hits = homestead_cli::ops::search_records(&c, "Oat milk", None, 10).unwrap();
        assert!(hits["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["path"] == "grocery_items/sample-oat-milk"));

        // 3. Pull an installed app from the hub and a non-installed starter app from registry.
        let pulled_installed = dir.join("pulled-grocery");
        let (_, src1) =
            homestead_cli::ops::pull_app(Some(&c), "grocery-list", &pulled_installed, false)
                .unwrap();
        assert!(src1.contains("installed app"), "{src1}");
        assert!(pulled_installed.join("manifest.json").exists());
        assert!(pulled_installed.join("AGENTS.md").exists());
        assert!(validate(&read_bundle(&pulled_installed).unwrap()).is_ok());

        let pulled_registry = dir.join("pulled-documents");
        let (_, src2) =
            homestead_cli::ops::pull_app(Some(&c), "documents", &pulled_registry, true).unwrap();
        assert!(src2.contains("built-in starter registry"), "{src2}");
        assert!(pulled_registry.join("manifest.json").exists());
        assert!(validate(&read_bundle(&pulled_registry).unwrap()).is_ok());

        // 4. Invite a new family member + render terminal QR code.
        let inv = homestead_cli::ops::invite_person(&c, "Sam Rivera", "member", 3).unwrap();
        let link = inv["invite_link"].as_str().unwrap();
        assert!(link.contains("/i/"), "{link}");
        let qr = homestead_cli::ops::render_terminal_qr(link).unwrap();
        assert!(qr.contains('█') && qr.lines().count() > 10);

        // 4b. Fetch live TypeScript definitions and AEP OpenAPI 3.1 spec via CLI client.
        let dts = c.call_text("GET", "v1/types:typescript").unwrap();
        assert!(dts.contains("export type GroceryItemPath = ResourcePath<\"grocery_items\">;"));
        assert!(dts.contains("export interface CollectionPathMap {"));
        let openapi = c.call("GET", "v1/openapi.json", None).unwrap();
        assert_eq!(openapi["openapi"], "3.1.0");
        assert_eq!(
            openapi["components"]["schemas"]["GroceryItem"]["x-aep-resource"]["plural"],
            "grocery_items"
        );

        // 5. Undo & uninstall app cleanly.
        let undo = homestead_cli::ops::undo_app_changes(&c, "grocery-list", None).unwrap();
        assert!(undo.is_object());
        homestead_cli::ops::uninstall_app(&c, "grocery-list", false).unwrap();
        let (after, _) = homestead_cli::ops::list_apps(&c).unwrap();
        assert!(after.is_empty());

        let _ = std::fs::remove_dir_all(dir);
    })
    .await
    .unwrap();
}


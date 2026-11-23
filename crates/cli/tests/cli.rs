use std::path::PathBuf;

use homestead_cli::*;
use homestead_core::Store;
use homestead_hub::{Config, Hub};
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
    let router = homestead_hub::router(hub);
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
        assert!(agents.contains("homestead dev") && agents.contains("## Rules that save you a rejected proposal"));
        assert!(agents.contains("## Patterns") && !agents.contains("## Before you propose"));
        assert_eq!(std::fs::read_to_string(app.join("CLAUDE.md")).unwrap(), "@AGENTS.md\n");

        let files = read_bundle(&app).unwrap();
        assert!(files.contains_key("handlers/hello.js"));
        assert!(!files.contains_key("AGENTS.md") && !files.contains_key("CLAUDE.md"), "agent notes stay out of the bundle");

        // Starting from an example renames it, fields and all.
        let tags = new_from_example(&dir, "spend-sorter", "receipt-tagger").unwrap();
        let bundle = read_bundle(&tags).unwrap();
        let manifest = String::from_utf8(bundle["manifest.json"].clone()).unwrap();
        assert!(manifest.contains("\"spend-sorter\""));
        assert!(String::from_utf8(bundle["handlers/tag.js"].clone()).unwrap().contains("ext: { spend_sorter:"));
        assert!(validate(&bundle).is_ok());
        assert!(new_from_example(&dir, "x-app", "nope").is_err());
        let summary = validate(&files).unwrap();
        assert_eq!(summary[0], "Read events");

        let client = Client::new(&hub, &admin);
        let (state, installed) = dev_install(&client, &app).unwrap();
        assert_eq!(installed["version"], "0.1.1001");
        let (again, installed) = dev_install(&client, &app).unwrap();
        assert_eq!(again.sandbox, state.sandbox, "reuses the sandbox");
        assert_eq!(installed["version"], "0.1.1002");

        let run = dev_run(&client, &app, "hello", json!(null)).unwrap();
        assert_eq!(run["status"], "succeeded", "{run}");
        assert!(run["result"]["events"].as_array().unwrap().len() > 1, "sample events: {run}");

        let preview = deploy_preview(&client, &app).unwrap();
        assert_eq!(preview["version"], "0.1.0");
        let out = deploy(&client, &app).unwrap();
        assert_eq!(out["installed"]["version"], "0.1.0");

        // A builder agent's token proposes instead.
        let created = client
            .call("POST", "v1/apps?id=builder", Some(&json!({"display_name": "Builder", "scopes": ["proposals:write", "sandboxes:write"]})))
            .unwrap();
        assert_eq!(created["id"], "builder");
        let token = client.call("POST", "v1/apps/builder:issueToken", None).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();
        let manifest_path = app.join("manifest.json");
        let text = std::fs::read_to_string(&manifest_path).unwrap().replace("0.1.0", "0.2.0");
        std::fs::write(&manifest_path, text).unwrap();
        let builder = Client::new(&hub, &token);
        let out = deploy(&builder, &app).unwrap();
        assert_eq!(out["proposed"]["state"], "open");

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

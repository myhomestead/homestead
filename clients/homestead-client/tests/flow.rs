//! A phone app's whole life with a real Homestead: connecting, waiting for
//! an admin, syncing, offline changes, conflicts, watching, signing out.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use homestead_client::*;
use homestead_core::Store;
use homestead_hub::{Config, Hub};
use serde_json::{json, Value};

async fn start_hub() -> (String, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let store = Store::open_in_memory().unwrap();
    let admin = store
        .complete_setup("Test Homestead", "alex", "Alex")
        .unwrap()
        .token;
    let tasks: homestead_core::Collection = serde_json::from_value(json!({
        "name": "tasks",
        "type_name": "task",
        "id_prefix": "tk",
        "fields": [
            {"name": "title", "kind": "string", "required": true},
            {"name": "list", "kind": "string"},
            {"name": "done", "kind": "bool"},
            {"name": "due_time", "kind": "timestamp"},
            {"name": "complete_time", "kind": "timestamp"},
            {"name": "assignees", "kind": "array", "of": {"kind": "reference", "collection": "people"}},
            {"name": "notes", "kind": "string"}
        ]
    }))
    .unwrap();
    store.register_collection(&tasks, "people/alex").unwrap();
    let hub = Hub::new(
        store,
        Config {
            origin: format!("http://localhost:{port}"),
            setup_code: None,
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let router = homestead_hub::router(hub);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (format!("http://127.0.0.1:{port}"), admin)
}

fn api(hub: &str, token: &str, method: &str, path: &str, body: Option<Value>) -> Value {
    let req = ureq::request(method, &format!("{hub}/{path}"))
        .set("authorization", &format!("Bearer {token}"));
    let res = match body {
        Some(b) => req.send_json(b),
        None => req.call(),
    };
    match res {
        Ok(r) => r.into_json().unwrap_or(Value::Null),
        Err(ureq::Error::Status(code, r)) => panic!(
            "{method} {path}: {code} {}",
            r.into_string().unwrap_or_default()
        ),
        Err(e) => panic!("{e}"),
    }
}

fn person(hub: &str, admin: &str, id: &str) -> String {
    api(
        hub,
        admin,
        "POST",
        &format!("v1/people?id={id}"),
        Some(json!({"display_name": id, "role": "member"})),
    );
    let inv = api(
        hub,
        admin,
        "POST",
        "v1/invites",
        Some(json!({"person": format!("people/{id}")})),
    );
    let claim = ureq::post(&format!(
        "{hub}/v1/invites/{}:claim",
        inv["id"].as_str().unwrap()
    ))
    .send_json(json!({"secret": inv["secret"]}))
    .unwrap()
    .into_json::<Value>()
    .unwrap();
    claim["token"].as_str().unwrap().to_string()
}

/// The browser's part: follow the sign-in link, approve as `who` on the
/// approval page, and land on the app's redirect.
fn approve_in_browser(hub: &str, url: &str, who: &str) -> String {
    let res = ureq::AgentBuilder::new()
        .redirects(0)
        .build()
        .get(url)
        .call()
        .unwrap();
    let location = res.header("location").unwrap().to_string();
    let id = location.rsplit('/').next().unwrap();
    let r = api(
        hub,
        who,
        "POST",
        &format!("v1/oauth-requests/{id}:approve"),
        Some(json!({})),
    );
    r["redirect_uri"].as_str().unwrap().to_string()
}

fn app(dir: &std::path::Path) -> Arc<Homestead> {
    Homestead::new(
        AppConfig {
            client_id: String::new(),
            client_name: "Chorely".into(),
            redirect_uri: "app.chorely.test:/oauth".into(),
            scopes: vec!["tasks:write".into()],
            data_dir: dir.join("copy").to_string_lossy().into(),
            schema_version: 0,
            collections_json: "[]".into(),
            access_policy_json: String::new(),
            native_links_json: String::new(),
        },
        FileStore::new(dir.join("secrets.json").to_string_lossy().into()),
    )
    .unwrap()
}

fn titles(h: &Homestead) -> Vec<String> {
    let mut t: Vec<String> = h
        .records("tasks".into())
        .unwrap()
        .iter()
        .map(|r| {
            serde_json::from_str::<Value>(&r.json).unwrap()["title"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    t.sort();
    t
}

#[derive(Default)]
struct Heard {
    syncs: Mutex<Vec<SyncReport>>,
    statuses: Mutex<Vec<Status>>,
}

impl ChangeListener for Heard {
    fn on_sync(&self, report: SyncReport) {
        self.syncs.lock().unwrap().push(report);
    }
    fn on_status(&self, status: Status) {
        self.statuses.lock().unwrap().push(status);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_app_connects_syncs_and_works_offline() {
    let (hub, admin) = start_hub().await;
    let dir = std::env::temp_dir().join(format!("hs-client-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    tokio::task::spawn_blocking(move || {
        let maya = person(&hub, &admin, "maya");
        api(&hub, &admin, "POST", "v1/tasks?id=milk", Some(json!({"title": "Milk", "list": "Groceries"})));

        // Typed or scanned addresses become one form.
        assert_eq!(homestead_address("Ellis.Example.com/#/x".into()).unwrap(), "https://ellis.example.com");
        assert!(homestead_address("ftp://x".into()).is_err());

        let h = app(&dir);
        assert_eq!(h.status(), Status::SignedOut);
        assert!(matches!(h.start_sign_in("http://127.0.0.1:1".into()), Err(HomesteadError::Unreachable { .. })));

        // Maya connects; the family hasn't allowed Chorely yet.
        let url = h.start_sign_in(hub.clone()).unwrap();
        assert!(url.contains("scope=tasks%3Awrite"), "{url}");
        let back = approve_in_browser(&hub, &url, &maya);
        assert!(matches!(h.finish_sign_in("app.chorely.test:/oauth?code=x&state=nope".into()), Err(HomesteadError::Invalid { .. })));
        let status = h.finish_sign_in(back.clone()).unwrap();
        assert_eq!(status, Status::WaitingForAdmin { homestead: hub.clone(), person: "people/maya".into() });
        assert!(matches!(h.sync(), Err(HomesteadError::WaitingForAdmin { .. })));

        // Changes made meanwhile wait.
        let dishes = h.create("tasks".into(), json!({"title": "Dishes", "list": "Chores"}).to_string()).unwrap();
        assert_eq!(h.pending_changes().unwrap(), 1);
        assert!(dishes.etag.is_empty());

        // An admin allows it: it works, without signing in again.
        let approvals = api(&hub, &admin, "GET", "v1/app-approvals", None);
        let key = approvals["results"][0]["app_key"].as_str().unwrap().to_string();
        api(&hub, &admin, "POST", &format!("v1/app-approvals/{key}:approve"), None);
        assert!(matches!(h.status(), Status::Connected { ref person, .. } if person == "people/maya"));
        let report = h.sync().unwrap();
        assert_eq!(report.sent, 1, "{report:?}");
        assert_eq!(report.changed, ["tasks"]);
        assert_eq!(h.pending_changes().unwrap(), 0);
        assert_eq!(titles(&h), ["Dishes", "Milk"]);
        let on_hub = api(&hub, &admin, "GET", &format!("v1/tasks/{}", dishes.id), None);
        assert_eq!(on_hub["title"], "Dishes");

        // Changes on the Homestead come down the feed.
        api(&hub, &admin, "PATCH", "v1/tasks/milk", Some(json!({"title": "Oat milk"})));
        api(&hub, &admin, "POST", "v1/tasks?id=bread", Some(json!({"title": "Bread"})));
        let report = h.sync().unwrap();
        assert_eq!(report.changed, ["tasks"]);
        assert_eq!(titles(&h), ["Bread", "Dishes", "Oat milk"]);
        api(&hub, &admin, "DELETE", "v1/tasks/bread", None);
        h.sync().unwrap();
        assert_eq!(titles(&h), ["Dishes", "Oat milk"]);

        // Someone else changed it first: Maya's field goes on top of theirs.
        api(&hub, &admin, "PATCH", "v1/tasks/milk", Some(json!({"notes": "2%"})));
        h.update("tasks".into(), "milk".into(), json!({"done": true}).to_string()).unwrap();
        let milk = api(&hub, &admin, "GET", "v1/tasks/milk", None);
        assert_eq!((milk["done"].clone(), milk["notes"].clone()), (json!(true), json!("2%")), "{milk}");

        // A refused change is dropped, and the copy goes back to the truth.
        let bad = h.create("tasks".into(), json!({"title": 5}).to_string()).unwrap();
        let report = h.sync().unwrap();
        assert_eq!(report.refused.len(), 1, "{report:?}");
        assert!(h.record("tasks".into(), bad.id).unwrap().is_none());

        // An expired access token is renewed, and the renewal kept.
        let secrets = dir.join("secrets.json");
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&secrets).unwrap()).unwrap();
        let mut session: Value = serde_json::from_str(saved["homestead.session"].as_str().unwrap()).unwrap();
        let old_refresh = session["refresh"].clone();
        session["access"] = "hso_expired".into();
        saved["homestead.session"] = session.to_string().into();
        std::fs::write(&secrets, saved.to_string()).unwrap();
        assert!(matches!(h.status(), Status::Connected { .. }));
        let saved: Value = serde_json::from_slice(&std::fs::read(&secrets).unwrap()).unwrap();
        let session: Value = serde_json::from_str(saved["homestead.session"].as_str().unwrap()).unwrap();
        assert_ne!(session["refresh"], old_refresh, "rotated");

        // Watching hears about changes as they happen.
        let heard = Arc::new(Heard::default());
        let watcher = h.clone().watch(heard.clone());
        std::thread::sleep(Duration::from_millis(500));
        api(&hub, &admin, "POST", "v1/tasks?id=eggs", Some(json!({"title": "Eggs"})));
        let mut got = false;
        for _ in 0..50 {
            if heard.syncs.lock().unwrap().iter().any(|r| r.changed.contains(&"tasks".to_string())) && titles(&h).contains(&"Eggs".to_string()) {
                got = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        watcher.stop();
        assert!(got, "heard: {:?}", heard.syncs.lock().unwrap());
        assert!(matches!(heard.statuses.lock().unwrap()[0], Status::Connected { .. }));

        // A second phone whose Homestead can't be reached keeps working.
        let other = dir.join("offline");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            other.join("secrets.json"),
            json!({"homestead.session": json!({"hub": "http://127.0.0.1:1", "client_id": "x", "access": "a", "refresh": "r"}).to_string()}).to_string(),
        )
        .unwrap();
        let offline = app(&other);
        assert_eq!(offline.status(), Status::Unreachable { homestead: "http://127.0.0.1:1".into() });
        offline.create("tasks".into(), json!({"title": "Later"}).to_string()).unwrap();
        assert!(matches!(offline.sync(), Err(HomesteadError::Unreachable { .. })));
        assert_eq!(offline.pending_changes().unwrap(), 1);

        // Signing out ends the connection on the Homestead too.
        h.sign_out();
        assert_eq!(h.status(), Status::SignedOut);
        assert!(h.records("tasks".into()).unwrap().is_empty());
        let conns = api(&hub, &admin, "GET", "v1/agent-connections", None);
        assert_eq!(conns["results"].as_array().unwrap().len(), 0, "{conns}");
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn native_app_schema_handshake_binding_blobs_state_and_evolution() {
    let (hub, admin) = start_hub().await;
    let dir = std::env::temp_dir().join(format!("hs-client-native-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    tokio::task::spawn_blocking(move || {
        let maya = person(&hub, &admin, "maya");
        // Seed one matching grocery task and one non-grocery task on the Homestead.
        api(
            &hub,
            &admin,
            "POST",
            "v1/tasks?id=apples",
            Some(json!({"title": "Apples", "list": "Groceries", "done": false})),
        );
        api(
            &hub,
            &admin,
            "POST",
            "v1/tasks?id=rent",
            Some(json!({"title": "Pay rent", "list": "Bills", "done": false})),
        );

        let v1_schema = json!([
            {
                "name": "grocery_items",
                "type_name": "grocery_item",
                "description": "Items on the family grocery list",
                "fields": [
                    {"name": "item", "kind": "string", "required": true},
                    {"name": "bought", "kind": "bool"},
                    {"name": "aisle", "kind": "string"}
                ]
            }
        ]);
        let make_client = |schema_version: u32, schema: &Value| {
            Homestead::new(
                AppConfig {
                    client_id: String::new(),
                    client_name: "GroceryGo".into(),
                    redirect_uri: "app.grocerygo.test:/oauth".into(),
                    scopes: vec![
                        "grocery_items:write".into(),
                        "blobs:write".into(),
                        "blobs:read".into(),
                    ],
                    data_dir: dir.join("copy").to_string_lossy().into(),
                    schema_version,
                    collections_json: schema.to_string(),
                    access_policy_json: String::new(),
            native_links_json: String::new(),
                },
                FileStore::new(dir.join("secrets.json").to_string_lossy().into()),
            )
            .unwrap()
        };

        let h1 = make_client(1, &v1_schema);

        // Zero-website dynamic registration sends schema_version & collections during start_sign_in.
        let url = h1.start_sign_in(hub.clone()).unwrap();
        let back = approve_in_browser(&hub, &url, &maya);
        let status = h1.finish_sign_in(back).unwrap();
        assert_eq!(
            status,
            Status::WaitingForAdmin {
                homestead: hub.clone(),
                person: "people/maya".into()
            }
        );

        // Before admin approval: sync reports WaitingForAdmin and app state is refused (403).
        assert!(matches!(h1.sync(), Err(HomesteadError::WaitingForAdmin { .. })));
        assert!(matches!(
            h1.get_state(),
            Err(HomesteadError::Refused { status: 403, .. })
        ));

        // Offline write while waiting for approval.
        let queued = h1
            .create(
                "grocery_items".into(),
                json!({"item": "Oat milk", "aisle": "Dairy", "bought": false}).to_string(),
            )
            .unwrap();
        assert_eq!(h1.pending_changes().unwrap(), 1);

        // Admin inspects the approval request: declared collections arrived via /oauth/register.
        let approvals = api(&hub, &admin, "GET", "v1/app-approvals", None);
        let approval = &approvals["results"][0];
        let app_key = approval["app_key"].as_str().unwrap().to_string();
        assert_eq!(approval["schema_version"], 1);
        assert_eq!(approval["collections"][0]["name"], "grocery_items");

        // Admin approves with a field-mapped binding onto the existing `tasks` collection.
        api(
            &hub,
            &admin,
            "POST",
            &format!("v1/app-approvals/{app_key}:approve"),
            Some(json!({
                "collection_resolutions": {
                    "grocery_items": {
                        "mode": "bind_existing",
                        "target_collection": "tasks",
                        "field_map": {
                            "item": "title",
                            "bought": "done"
                        },
                        "filter": "list == \"Groceries\"",
                        "defaults": {
                            "list": "Groceries"
                        }
                    }
                }
            })),
        );
        assert!(matches!(h1.status(), Status::Connected { .. }));

        // Sync pushes queued item through the binding and pulls only Groceries tasks.
        let report = h1.sync().unwrap();
        assert_eq!(report.sent, 1, "{report:?}");
        assert_eq!(h1.pending_changes().unwrap(), 0);
        let local = h1.records("grocery_items".into()).unwrap();
        let mut names: Vec<String> = local
            .iter()
            .map(|r| {
                serde_json::from_str::<Value>(&r.json).unwrap()["item"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        names.sort();
        assert_eq!(names, ["Apples", "Oat milk"], "non-grocery tasks stay filtered out");

        // Verify the underlying household task has mapped fields + ext spillover.
        let on_hub = api(&hub, &admin, "GET", &format!("v1/tasks/{}", queued.id), None);
        assert_eq!(on_hub["title"], "Oat milk");
        assert_eq!(on_hub["list"], "Groceries");
        assert_eq!(on_hub["done"], false);
        let ext_obj = on_hub["ext"].as_object().expect("ext spillover");
        assert!(
            ext_obj.values().any(|ns| ns["aisle"] == "Dairy"),
            "unmapped field aisle should spill into ext: {on_hub}"
        );

        // Update via native client maps `bought` -> `done` on household task.
        h1.update(
            "grocery_items".into(),
            "apples".into(),
            json!({"bought": true}).to_string(),
        )
        .unwrap();
        h1.sync().unwrap();
        let apples = api(&hub, &admin, "GET", "v1/tasks/apples", None);
        assert_eq!(apples["done"], true);

        // Blob upload, download (byte-for-byte), 401 refresh retry, and delete.
        let png_bytes: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
        let info = h1
            .upload_blob(png_bytes.clone(), "image/png".into())
            .unwrap();
        assert!(info.path.starts_with("blobs/"), "{info:?}");
        assert_eq!(info.size, png_bytes.len() as u64);
        assert_eq!(info.content_type, "image/png");
        assert!(!info.sha256.is_empty());

        let downloaded = h1.download_blob(info.path.clone()).unwrap();
        assert_eq!(downloaded, png_bytes);

        // Force an expired access token and verify download_blob refreshes on 401.
        let secrets_path = dir.join("secrets.json");
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&secrets_path).unwrap()).unwrap();
        let mut sess: Value = serde_json::from_str(saved["homestead.session"].as_str().unwrap()).unwrap();
        sess["access"] = "hso_expired_blob".into();
        saved["homestead.session"] = sess.to_string().into();
        std::fs::write(&secrets_path, saved.to_string()).unwrap();
        let downloaded_after_refresh = h1.download_blob(info.path.clone()).unwrap();
        assert_eq!(downloaded_after_refresh, png_bytes);

        h1.delete_blob(info.path.clone()).unwrap();
        assert!(matches!(
            h1.download_blob(info.path),
            Err(HomesteadError::Refused { status: 404, .. })
        ));

        // App state get & merge-patch update for a native OAuth app.
        let initial_state: Value = serde_json::from_str(&h1.get_state().unwrap()).unwrap();
        assert_eq!(initial_state["values"], json!({}));
        let updated_state: Value = serde_json::from_str(
            &h1.update_state(json!({"sort": "aisle", "compact": true}).to_string())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            updated_state["values"],
            json!({"sort": "aisle", "compact": true})
        );
        let patched_state: Value = serde_json::from_str(
            &h1.update_state(json!({"compact": null, "theme": "sage"}).to_string())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            patched_state["values"],
            json!({"sort": "aisle", "theme": "sage"})
        );
        assert!(matches!(
            h1.update_state("[1, 2]".into()),
            Err(HomesteadError::Invalid { .. })
        ));

        // run_handler validates input and reaches POST /v1/apps/{id}:runHandler.
        assert!(matches!(
            h1.run_handler("".into(), None),
            Err(HomesteadError::Invalid { .. })
        ));
        assert!(matches!(
            h1.run_handler("sync".into(), Some("{bad".into())),
            Err(HomesteadError::Invalid { .. })
        ));
        assert!(matches!(
            h1.run_handler("missing".into(), Some(json!({"x": 1}).to_string())),
            Err(HomesteadError::Refused { status: 412, .. })
        ));

        // Positive run_handler check against an installed app with a callable handler.
        let b64 = |s: &str| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, s);
        let helper_manifest = json!({
            "manifest_version": 1,
            "id": "echoer",
            "display_name": "Echoer",
            "version": "1.0.0",
            "permissions": ["people:read"],
            "pages": {"entry": "pages/index.html"},
            "handlers": [{
                "id": "echo",
                "file": "handlers/echo.js",
                "from_pages": true
            }]
        })
        .to_string();
        let helper_bundle = json!({
            "manifest.json": b64(&helper_manifest),
            "pages/index.html": b64("<!doctype html><html><body>ok</body></html>"),
            "handlers/echo.js": b64("function run(event) { return { echoed: event.input.msg }; }"),
        });
        api(
            &hub,
            &admin,
            "POST",
            "v1/apps:install",
            Some(json!({"files": helper_bundle})),
        );
        let echo_dir = dir.join("echo");
        let echo_secrets = FileStore::new(echo_dir.join("secrets.json").to_string_lossy().into());
        // Issue a page token for admin so runHandler's `from_pages` check succeeds.
        let echo_open = ureq::AgentBuilder::new()
            .redirects(0)
            .build()
            .get(&format!("{hub}/v1/apps/echoer:authorizePage?return_to=/index.html"))
            .set("cookie", &format!("hs_session={admin}"))
            .call()
            .unwrap();
        let echo_loc = echo_open.header("location").unwrap();
        let echo_page_token = echo_loc
            .split_once("#homestead_token=")
            .map(|(_, t)| t.to_string())
            .expect("page token in redirect fragment");
        echo_secrets.set(
            "homestead.session".into(),
            json!({
                "hub": hub,
                "client_id": "echoer",
                "access": echo_page_token,
                "refresh": "unused"
            })
            .to_string(),
        );
        let echo_client = Homestead::new(
            AppConfig {
                client_id: "echoer".into(),
                client_name: "Echoer".into(),
                redirect_uri: "app.echoer.test:/oauth".into(),
                scopes: vec!["people:read".into()],
                data_dir: echo_dir.join("copy").to_string_lossy().into(),
                schema_version: 0,
                collections_json: "[]".into(),
                access_policy_json: String::new(),
            native_links_json: String::new(),
            },
            echo_secrets,
        )
        .unwrap();
        let run_out: Value = serde_json::from_str(
            &echo_client
                .run_handler("echo".into(), Some(json!({"msg": "hello"}).to_string()))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(run_out["result"]["echoed"], "hello", "{run_out}");

        // Schema evolution v1 -> v2 (additive optional field): explicit sync_schema().
        let v2_schema = json!([
            {
                "name": "grocery_items",
                "type_name": "grocery_item",
                "description": "Items on the family grocery list",
                "fields": [
                    {"name": "item", "kind": "string", "required": true},
                    {"name": "bought", "kind": "bool"},
                    {"name": "aisle", "kind": "string"},
                    {"name": "quantity", "kind": "string"}
                ]
            }
        ]);
        let h2 = make_client(2, &v2_schema);
        let evo = h2.sync_schema().unwrap();
        assert_eq!(
            evo,
            SchemaSyncResult {
                status: "applied".into(),
                proposal: None
            }
        );
        // Cached schema hash makes the next sync_schema() a fast "unchanged" no-op.
        assert_eq!(
            h2.sync_schema().unwrap(),
            SchemaSyncResult {
                status: "unchanged".into(),
                proposal: None
            }
        );
        // v2 client can immediately write and read the new field via X-Homestead-Schema-Version: 2.
        let eggs = h2
            .create(
                "grocery_items".into(),
                json!({"item": "Eggs", "quantity": "1 dozen", "bought": false}).to_string(),
            )
            .unwrap();
        h2.sync().unwrap();
        let eggs_local = h2.record("grocery_items".into(), eggs.id.clone()).unwrap().unwrap();
        let eggs_json: Value = serde_json::from_str(&eggs_local.json).unwrap();
        assert_eq!(eggs_json["quantity"], "1 dozen");

        // Schema evolution v2 -> v3: auto-triggered at the start of sync() without calling sync_schema()!
        let v3_schema = json!([
            {
                "name": "grocery_items",
                "type_name": "grocery_item",
                "description": "Items on the family grocery list",
                "fields": [
                    {"name": "item", "kind": "string", "required": true},
                    {"name": "bought", "kind": "bool"},
                    {"name": "aisle", "kind": "string"},
                    {"name": "quantity", "kind": "string"},
                    {"name": "brand", "kind": "string"}
                ]
            }
        ]);
        let h3 = make_client(3, &v3_schema);
        h3.sync().unwrap();
        let butter = h3
            .create(
                "grocery_items".into(),
                json!({"item": "Butter", "brand": "Kerrygold", "bought": false}).to_string(),
            )
            .unwrap();
        h3.sync().unwrap();
        let butter_local = h3.record("grocery_items".into(), butter.id).unwrap().unwrap();
        let butter_json: Value = serde_json::from_str(&butter_local.json).unwrap();
        assert_eq!(butter_json["brand"], "Kerrygold");

        // Breaking schema evolution v3 -> v4 (field kind change): returns pending_approval + proposal
        // and does NOT cache the schema hash.
        let v4_breaking = json!([
            {
                "name": "grocery_items",
                "type_name": "grocery_item",
                "description": "Items on the family grocery list",
                "fields": [
                    {"name": "item", "kind": "string", "required": true},
                    {"name": "bought", "kind": "bool"},
                    {"name": "aisle", "kind": "string"},
                    {"name": "quantity", "kind": "number"},
                    {"name": "brand", "kind": "string"}
                ]
            }
        ]);
        let h4 = make_client(4, &v4_breaking);
        let pending1 = h4.sync_schema().unwrap();
        assert_eq!(pending1.status, "pending_approval");
        assert!(
            pending1
                .proposal
                .as_deref()
                .is_some_and(|p| p.starts_with("proposals/")),
            "{pending1:?}"
        );
        // Calling sync_schema() again must still report pending_approval (not cached as unchanged).
        let pending2 = h4.sync_schema().unwrap();
        assert_eq!(pending2, pending1);

        h3.sign_out();
        assert_eq!(h3.status(), Status::SignedOut);
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

#[derive(Default)]
struct StreamCollector {
    chunks: Arc<Mutex<Vec<String>>>,
}

impl AiStreamCallback for StreamCollector {
    fn on_delta(&self, chunk: AiStreamChunk) {
        self.chunks.lock().unwrap().push(chunk.text);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn native_app_ai_capabilities_generate_extract_and_stream() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let (hub, admin) = start_hub().await;
    let dir = std::env::temp_dir().join(format!("hs-client-ai-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    // Mock local OpenAI-compatible server handling JSON, structured extraction, and SSE streaming.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mock_port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end = None;
            let mut content_len = 0usize;
            while let Ok(n) = stream.read(&mut tmp) {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&buf[..pos]);
                        for line in headers.lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if let Some(end) = header_end {
                    if buf.len() >= end + content_len {
                        break;
                    }
                }
            }
            let body_str = header_end
                .map(|end| String::from_utf8_lossy(&buf[end..]).to_string())
                .unwrap_or_default();
            let req_json: Value = serde_json::from_str(&body_str).unwrap_or(Value::Null);
            if req_json["stream"].as_bool().unwrap_or(false) {
                let sse = concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Stream \"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"works!\"}}],\"usage\":{\"prompt_tokens\":8,\"completion_tokens\":4}}\n\n",
                    "data: [DONE]\n\n"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            } else {
                let content = if body_str.contains("merchant") {
                    r#"{"merchant":"Fresh Mart","total":27.4}"#
                } else {
                    "Hello from native AI!"
                };
                let body = json!({
                    "choices": [{ "message": { "content": content } }],
                    "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        }
    });

    tokio::task::spawn_blocking(move || {
        // Configure local fast + vision AI on the hub.
        api(
            &hub,
            &admin,
            "PATCH",
            "v1/homestead/ai-settings",
            Some(json!({
                "mode": "local",
                "local_provider": { "kind": "ollama", "base_url": format!("http://127.0.0.1:{mock_port}") },
                "tiers": {
                    "fast": { "provider": "local", "model": "llama3.2" },
                    "vision": { "provider": "local", "model": "llava" }
                }
            })),
        );

        let maya = person(&hub, &admin, "maya");
        let client = Homestead::new(
            AppConfig {
                client_id: String::new(),
                client_name: "ReceiptPal".into(),
                redirect_uri: "app.receiptpal.test:/oauth".into(),
                scopes: vec![
                    "ai:use".into(),
                    "ai:vision".into(),
                    "blobs:read".into(),
                    "blobs:write".into(),
                ],
                data_dir: dir.join("copy").to_string_lossy().into(),
                schema_version: 1,
                collections_json: "[]".into(),
                access_policy_json: String::new(),
            native_links_json: String::new(),
            },
            FileStore::new(dir.join("secrets.json").to_string_lossy().into()),
        )
        .unwrap();

        let url = client.start_sign_in(hub.clone()).unwrap();
        let back = approve_in_browser(&hub, &url, &maya);
        client.finish_sign_in(back).unwrap();
        let approvals = api(&hub, &admin, "GET", "v1/app-approvals", None);
        let key = approvals["results"][0]["app_key"]
            .as_str()
            .unwrap()
            .to_string();
        api(
            &hub,
            &admin,
            "POST",
            &format!("v1/app-approvals/{key}:approve"),
            None,
        );

        // 1. ai_capabilities
        let caps = client.ai_capabilities().unwrap();
        assert!(caps.available);
        assert!(caps.tiers.fast);
        assert!(!caps.tiers.smart);
        assert!(caps.tiers.vision);
        assert!(!caps.local_only);
        assert!(caps.remaining_today > 0);

        // 2. ai_generate
        let gen = client
            .ai_generate(AiGenerateRequest {
                prompt: "Say hello".into(),
                system: None,
                tier: Some("fast".into()),
                schema_json: None,
                blobs: vec![],
                max_tokens: Some(64),
            })
            .unwrap();
        assert_eq!(gen.text.as_deref(), Some("Hello from native AI!"));
        assert_eq!(gen.tier, "fast");
        assert_eq!(gen.provider_kind, "local");
        assert_eq!(gen.usage.input_tokens, 10);
        assert_eq!(gen.usage.output_tokens, 5);

        // 3. ai_extract with vision blob & schema_json
        let png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
        let blob = client.upload_blob(png, "image/png".into()).unwrap();
        let ext = client
            .ai_extract(AiGenerateRequest {
                prompt: "Parse receipt".into(),
                system: None,
                tier: Some("vision".into()),
                schema_json: Some(
                    json!({
                        "type": "object",
                        "required": ["merchant", "total"],
                        "properties": {
                            "merchant": { "type": "string" },
                            "total": { "type": "number" }
                        }
                    })
                    .to_string(),
                ),
                blobs: vec![blob.path],
                max_tokens: Some(128),
            })
            .unwrap();
        let extracted: Value = serde_json::from_str(ext.data_json.as_deref().unwrap()).unwrap();
        assert_eq!(extracted["merchant"], "Fresh Mart");
        assert_eq!(extracted["total"], 27.4);

        // 4. ai_generate_stream (with forced expired access token to verify 401 refresh retry!)
        let secrets_path = dir.join("secrets.json");
        let mut saved: Value =
            serde_json::from_slice(&std::fs::read(&secrets_path).unwrap()).unwrap();
        let mut sess: Value =
            serde_json::from_str(saved["homestead.session"].as_str().unwrap()).unwrap();
        sess["access"] = "hso_expired_ai_stream".into();
        saved["homestead.session"] = sess.to_string().into();
        std::fs::write(&secrets_path, saved.to_string()).unwrap();

        let chunks = Arc::new(Mutex::new(Vec::new()));
        let collector = StreamCollector {
            chunks: chunks.clone(),
        };
        let streamed = client
            .ai_generate_stream(
                AiGenerateRequest {
                    prompt: "Stream please".into(),
                    system: None,
                    tier: Some("fast".into()),
                    schema_json: None,
                    blobs: vec![],
                    max_tokens: Some(64),
                },
                Box::new(collector),
            )
            .unwrap();
        assert_eq!(*chunks.lock().unwrap(), vec!["Stream ", "works!"]);
        assert_eq!(streamed.text.as_deref(), Some("Stream works!"));
        assert_eq!(streamed.provider_kind, "local");
        assert_eq!(streamed.usage.output_tokens, 4);

        client.sign_out();
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn local_app_sign_in_auto_enrolls_mtls_cert_and_sign_out_revokes_it() {
    let dir = std::env::temp_dir().join(format!(
        "hs-client-mtls-{}",
        homestead_core::ids::random(8)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let (hub, admin) = start_hub().await;

    tokio::task::spawn_blocking(move || {
        let maya = person(&hub, &admin, "maya");
        let secrets_path = dir.join("secrets.json");
        let client = Homestead::new(
            AppConfig {
                client_id: String::new(),
                client_name: "ChoreMate".into(),
                redirect_uri: "app.choremate.test:/oauth".into(),
                scopes: vec!["tasks:write".into()],
                data_dir: dir.join("copy").to_string_lossy().into(),
                schema_version: 1,
                collections_json: "[]".into(),
                access_policy_json: String::new(),
            native_links_json: String::new(),
            },
            FileStore::new(secrets_path.to_string_lossy().into()),
        )
        .unwrap();

        let url = client.start_sign_in(hub.clone()).unwrap();
        let back = approve_in_browser(&hub, &url, &maya);
        client.finish_sign_in(back).unwrap();

        // While waiting for admin approval, no mTLS cert is issued yet.
        let saved: Value =
            serde_json::from_slice(&std::fs::read(&secrets_path).unwrap()).unwrap();
        assert!(
            saved.get("homestead.mtls").is_none(),
            "pending app should not enroll mTLS cert before admin approval"
        );
        let certs = api(&hub, &admin, "GET", "v1/homestead/front-door/client-certs", None);
        assert_eq!(certs["results"].as_array().unwrap().len(), 0);

        // Admin approves the app.
        let approvals = api(&hub, &admin, "GET", "v1/app-approvals", None);
        let key = approvals["results"][0]["app_key"]
            .as_str()
            .unwrap()
            .to_string();
        api(
            &hub,
            &admin,
            "POST",
            &format!("v1/app-approvals/{key}:approve"),
            None,
        );

        // Checking status on the local network automatically enrolls an mTLS cert.
        assert!(matches!(client.status(), Status::Connected { .. }));
        let saved: Value =
            serde_json::from_slice(&std::fs::read(&secrets_path).unwrap()).unwrap();
        let mtls: Value =
            serde_json::from_str(saved["homestead.mtls"].as_str().expect("homestead.mtls saved"))
                .unwrap();
        assert!(mtls["cert_pem"]
            .as_str()
            .unwrap()
            .contains("BEGIN CERTIFICATE"));
        assert!(mtls["key_pem"]
            .as_str()
            .unwrap()
            .contains("BEGIN PRIVATE KEY"));

        let certs = api(&hub, &admin, "GET", "v1/homestead/front-door/client-certs", None);
        let list = certs["results"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["kind"], "app");
        assert_eq!(list[0]["label"], "ChoreMate");
        assert_eq!(list[0]["active"], true);

        // Signing out revokes the OAuth connection AND the client cert automatically.
        client.sign_out();
        let saved: Value =
            serde_json::from_slice(&std::fs::read(&secrets_path).unwrap()).unwrap();
        assert!(saved.get("homestead.mtls").is_none());
        let certs = api(&hub, &admin, "GET", "v1/homestead/front-door/client-certs", None);
        let list = certs["results"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["active"], false);
        assert!(list[0]["revoke_time"].is_string());

        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_claims_app_invite_syncs_scoped_albums_checks_capabilities_and_resets_on_revoke() {
    let (hub, admin) = start_hub().await;
    let base = std::env::temp_dir().join(format!("hs-client-photos-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let mom_dir = base.join("mom");
    let grandma_dir = base.join("grandma");

    tokio::task::spawn_blocking(move || {
        let collections = json!([
            {
                "name": "albums",
                "type_name": "album",
                "id_prefix": "al",
                "fields": [{"name": "title", "kind": "string", "required": true}]
            },
            {
                "name": "photos",
                "type_name": "photo",
                "id_prefix": "ph",
                "fields": [
                    {"name": "album", "kind": "reference", "collection": "albums", "required": true},
                    {"name": "caption", "kind": "string"}
                ]
            }
        ]);
        let policy = json!({
            "member_default": "none",
            "inheritance": [
                { "collection": "photos", "via_field": "album", "target": "albums" }
            ],
            "capabilities": [
                { "id": "save_photo", "display_name": "Save photos", "default": false },
                { "id": "screenshot", "display_name": "Allow screenshots", "default": false }
            ],
            "roles": {
                "viewer": {
                    "display_name": "View only",
                    "records": {
                        "albums": ["read"],
                        "photos": ["read"]
                    },
                    "blobs": "read_referenced",
                    "default_capabilities": { "save_photo": false, "screenshot": false }
                }
            }
        });
        let scopes = vec![
            "albums:write".into(),
            "photos:write".into(),
            "grants:manage".into(),
            "groups:write".into(),
            "invites:create_guest".into(),
        ];

        // 1. Mom signs in and registers the native app with collections + access policy.
        let mom = Homestead::new(
            AppConfig {
                client_id: String::new(),
                client_name: "Family Photos".into(),
                redirect_uri: "app.familyphotos.test:/oauth".into(),
                scopes: scopes.clone(),
                data_dir: mom_dir.join("copy").to_string_lossy().into(),
                schema_version: 1,
                collections_json: collections.to_string(),
                access_policy_json: policy.to_string(),
                native_links_json: String::new(),
            },
            FileStore::new(mom_dir.join("secrets.json").to_string_lossy().into()),
        )
        .unwrap();
        let url = mom.start_sign_in(hub.clone()).unwrap();
        let back = approve_in_browser(&hub, &url, &admin);
        assert!(matches!(mom.finish_sign_in(back).unwrap(), Status::Connected { .. }));
        mom.sync().unwrap();

        // Mom creates two albums and two photos.
        api(&hub, &admin, "POST", "v1/albums?id=al-summer", Some(json!({"title": "Summer"})));
        api(&hub, &admin, "POST", "v1/albums?id=al-priv", Some(json!({"title": "Private"})));
        api(&hub, &admin, "POST", "v1/photos?id=ph-summer", Some(json!({"album": "albums/al-summer", "caption": "Beach"})));
        api(&hub, &admin, "POST", "v1/photos?id=ph-priv", Some(json!({"album": "albums/al-priv", "caption": "Secret"})));

        // Find the connected app's id from app-approvals.
        let approvals = api(&hub, &admin, "GET", "v1/app-approvals", None);
        let app_id = approvals["results"][0]["app_key"].as_str().unwrap().to_string();

        // Mom invites Grandma with per-person save_photo=true, screenshot=false, and viewer grant on Summer.
        let inv = api(
            &hub,
            &admin,
            "POST",
            &format!("v1/apps/{app_id}:inviteGuest"),
            Some(json!({
                "id": "grandma",
                "display_name": "Grandma",
                "app_capabilities": { "save_photo": true, "screenshot": false },
                "grants": [{ "target": "albums/al-summer", "role": "viewer" }]
            })),
        );
        let invite_link = inv["invite_link"].as_str().unwrap().replace("http://localhost:", "http://127.0.0.1:");
        let summer_grant_id = inv["grants"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["target"] == "albums/al-summer")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        // 2. Grandma installs the native app and claims the invite directly (no browser sign-in!).
        let grandma = Homestead::new(
            AppConfig {
                client_id: String::new(),
                client_name: "Family Photos".into(),
                redirect_uri: "app.familyphotos.test:/oauth".into(),
                scopes,
                data_dir: grandma_dir.join("copy").to_string_lossy().into(),
                schema_version: 1,
                collections_json: collections.to_string(),
                access_policy_json: policy.to_string(),
                native_links_json: String::new(),
            },
            FileStore::new(grandma_dir.join("secrets.json").to_string_lossy().into()),
        )
        .unwrap();
        let st = grandma
            .claim_app_invite(invite_link, Some("Grandma iPad".into()))
            .unwrap();
        assert!(matches!(st, Status::Connected { ref person, .. } if person == "people/grandma"), "{st:?}");

        // Sync skips :syncSchema for guest, caches permissions, and pulls ONLY Summer album & photo!
        grandma.sync().unwrap();
        assert_eq!(grandma.records("albums".into()).unwrap().len(), 1);
        assert_eq!(grandma.records("photos".into()).unwrap().len(), 1);
        assert_eq!(grandma.records("photos".into()).unwrap()[0].id, "ph-summer");
        assert!(grandma.can(Some("albums/al-summer".into()), "photos".into(), "read".into()).unwrap());
        assert!(!grandma.can(Some("albums/al-summer".into()), "photos".into(), "delete".into()).unwrap());
        assert!(grandma.capability(Some("albums/al-summer".into()), "save_photo".into()).unwrap());
        assert!(!grandma.capability(Some("albums/al-summer".into()), "screenshot".into()).unwrap());

        // 3. Mom revokes Grandma's grant on Summer -> Grandma's sync receives `op: "reset"` and purges local cache!
        api(&hub, &admin, "DELETE", &format!("v1/grants/{summer_grant_id}"), None);
        let rep = grandma.sync().unwrap();
        assert!(rep.changed.contains(&"photos".to_string()), "{rep:?}");
        assert_eq!(grandma.records("albums".into()).unwrap().len(), 0);
        assert_eq!(grandma.records("photos".into()).unwrap().len(), 0);
        assert!(!grandma.can(Some("albums/al-summer".into()), "photos".into(), "read".into()).unwrap());

        let _ = std::fs::remove_dir_all(&base);
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streaming_file_upload_and_variant_downloads_respect_view_only_policy() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use base64::Engine;

    let (hub, admin) = start_hub().await;
    tokio::task::spawn_blocking(move || {
        let base = std::env::temp_dir().join(format!(
            "homestead-client-media-{}",
            rand::random::<u64>()
        ));
        let mom_dir = base.join("mom");
        let gm_dir = base.join("grandma");
        std::fs::create_dir_all(&mom_dir).unwrap();
        std::fs::create_dir_all(&gm_dir).unwrap();

        let collections = json!([
            { "name": "albums", "fields": [{ "name": "title", "kind": "string", "required": true }] },
            { "name": "photos", "fields": [
                { "name": "album", "kind": "reference", "collection": "albums", "required": true },
                { "name": "blob", "kind": "reference", "collection": "blobs", "required": true }
            ]}
        ]);
        let policy = json!({
            "member_default": "none",
            "inheritance": [
                { "collection": "photos", "via_field": "album", "target": "albums" }
            ],
            "capabilities": [
                { "id": "save_photo", "display_name": "Save original", "default": false }
            ],
            "blob_policy": { "original_capability": "save_photo" },
            "roles": {
                "viewer": {
                    "display_name": "View only",
                    "records": { "albums": ["read"], "photos": ["read"] },
                    "blobs": "read_referenced",
                    "default_capabilities": { "save_photo": false }
                }
            }
        });
        let scopes = vec![
            "albums:write".into(),
            "photos:write".into(),
            "blobs:write_referenced".into(),
            "grants:manage".into(),
        ];

        // Install app and create album
        let manifest = json!({
            "manifest_version": 1,
            "id": "family-photos",
            "display_name": "Family Photos",
            "version": "1.0.0",
            "collections": collections,
            "permissions": scopes,
            "access": policy,
            "pages": { "entry": "index.html" }
        });
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
        api(
            &hub,
            &admin,
            "POST",
            "v1/apps:install",
            Some(json!({
                "files": {
                    "manifest.json": b64(&manifest.to_string()),
                    "index.html": b64("<h1>Photos</h1>")
                }
            })),
        );
        api(&hub, &admin, "POST", "v1/albums?id=al-1", Some(json!({"title": "Trip"})));

        // Connect Mom (admin) via app invite and stream-upload a JPEG file from disk.
        let mom_inv = api(
            &hub,
            &admin,
            "POST",
            "v1/invites",
            Some(json!({ "person": "people/alex", "app": "apps/family-photos" })),
        );
        let mom_link = mom_inv["invite_link"]
            .as_str()
            .unwrap()
            .replace("http://localhost:", "http://127.0.0.1:");
        let mom = Homestead::new(
            AppConfig {
                client_id: String::new(),
                client_name: "Family Photos".into(),
                redirect_uri: "app.familyphotos.test:/oauth".into(),
                scopes: scopes.clone(),
                data_dir: mom_dir.join("copy").to_string_lossy().into(),
                schema_version: 1,
                collections_json: collections.to_string(),
                access_policy_json: policy.to_string(),
                native_links_json: String::new(),
            },
            FileStore::new(mom_dir.join("secrets.json").to_string_lossy().into()),
        )
        .unwrap();
        mom.claim_app_invite(mom_link, Some("Mom Phone".into())).unwrap();

        // Write a 900x450 JPEG to disk and upload via upload_blob_file with progress callback.
        let src_jpg = base.join("photo.jpg");
        {
            let mut img = image::RgbImage::new(900, 450);
            for (x, y, px) in img.enumerate_pixels_mut() {
                *px = image::Rgb([(x % 256) as u8, (y % 256) as u8, 90]);
            }
            let mut out = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88)
                .encode(img.as_raw(), 900, 450, image::ColorType::Rgb8.into())
                .unwrap();
            std::fs::write(&src_jpg, &out).unwrap();
        }
        let expected_size = std::fs::metadata(&src_jpg).unwrap().len();

        struct Counter(Arc<AtomicU64>);
        impl TransferProgress for Counter {
            fn on_progress(&self, transferred_bytes: u64, _total_bytes: Option<u64>) {
                self.0.store(transferred_bytes, Ordering::SeqCst);
            }
        }
        let up_seen = Arc::new(AtomicU64::new(0));
        let uploaded = mom
            .upload_blob_file(
                src_jpg.to_string_lossy().into(),
                "image/jpeg".into(),
                Some(Box::new(Counter(up_seen.clone()))),
            )
            .unwrap();
        assert_eq!(uploaded.size, expected_size);
        assert_eq!(up_seen.load(Ordering::SeqCst), expected_size);

        api(
            &hub,
            &admin,
            "POST",
            "v1/photos?id=ph-1",
            Some(json!({"album": "albums/al-1", "blob": uploaded.path})),
        );

        // Invite Grandma with view-only access (save_photo = false).
        let gm_inv = api(
            &hub,
            &admin,
            "POST",
            "v1/apps/family-photos:inviteGuest",
            Some(json!({
                "display_name": "Grandma",
                "grants": [{ "target": "albums/al-1", "role": "viewer" }]
            })),
        );
        let gm_link = gm_inv["invite_link"]
            .as_str()
            .unwrap()
            .replace("http://localhost:", "http://127.0.0.1:");
        let grandma = Homestead::new(
            AppConfig {
                client_id: String::new(),
                client_name: "Family Photos".into(),
                redirect_uri: "app.familyphotos.test:/oauth".into(),
                scopes,
                data_dir: gm_dir.join("copy").to_string_lossy().into(),
                schema_version: 1,
                collections_json: collections.to_string(),
                access_policy_json: policy.to_string(),
                native_links_json: String::new(),
            },
            FileStore::new(gm_dir.join("secrets.json").to_string_lossy().into()),
        )
        .unwrap();
        grandma.claim_app_invite(gm_link, Some("Grandma iPad".into())).unwrap();

        // Grandma can download thumb into memory (400x200)
        let thumb_bytes = grandma
            .download_blob_variant(uploaded.path.clone(), "thumb".into(), String::new())
            .unwrap();
        let thumb_img = image::load_from_memory(&thumb_bytes).unwrap();
        assert_eq!((thumb_img.width(), thumb_img.height()), (400, 200));

        // Grandma downloading to disk with default variant gets downgraded `view` variant + progress callback!
        let dl_seen = Arc::new(AtomicU64::new(0));
        let dest = gm_dir.join("downloads/view.jpg");
        let meta = grandma
            .download_blob_to_file(
                uploaded.path.clone(),
                dest.to_string_lossy().into(),
                String::new(),
                String::new(),
                Some(Box::new(Counter(dl_seen.clone()))),
            )
            .unwrap();
        assert_eq!(meta.variant, "view");
        assert_eq!(meta.content_type, "image/jpeg");
        assert!(meta.size_bytes > 0);
        assert_eq!(dl_seen.load(Ordering::SeqCst), meta.size_bytes);
        assert!(dest.is_file());

        // Grandma requesting original is refused with 403!
        let err = grandma
            .download_blob_variant(uploaded.path.clone(), "original".into(), String::new())
            .unwrap_err();
        assert!(matches!(err, HomesteadError::Refused { status: 403, .. }), "{err:?}");

        let _ = std::fs::remove_dir_all(&base);
    })
    .await
    .unwrap();
}

fn write_test_jpeg(path: &std::path::Path, w: u32, h: u32, seed: u8) -> u64 {
    let mut img = image::RgbImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = image::Rgb([
            ((x as u8).wrapping_add(seed)),
            ((y as u8).wrapping_mul(3).wrapping_add(seed)),
            seed.wrapping_mul(7),
        ]);
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88)
        .encode(img.as_raw(), w, h, image::ColorType::Rgb8.into())
        .unwrap();
    std::fs::write(path, &out).unwrap();
    out.len() as u64
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn media_cache_lru_revalidation_and_automatic_revoke_and_downgrade_wipe() {
    use base64::Engine;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    let (hub, admin) = start_hub().await;
    tokio::task::spawn_blocking(move || {
        let base = std::env::temp_dir().join(format!(
            "homestead-client-mcache-{}",
            rand::random::<u64>()
        ));
        let mom_dir = base.join("mom");
        let gm_dir = base.join("grandma");
        std::fs::create_dir_all(&mom_dir).unwrap();
        std::fs::create_dir_all(&gm_dir).unwrap();

        let collections = json!([
            { "name": "albums", "fields": [{ "name": "title", "kind": "string", "required": true }] },
            { "name": "photos", "fields": [
                { "name": "album", "kind": "reference", "collection": "albums", "required": true },
                { "name": "blob", "kind": "reference", "collection": "blobs", "required": true },
                { "name": "caption", "kind": "string" }
            ]}
        ]);
        let policy = json!({
            "member_default": "none",
            "inheritance": [
                { "collection": "photos", "via_field": "album", "target": "albums" }
            ],
            "capabilities": [
                { "id": "save_photo", "display_name": "Save original", "default": false }
            ],
            "blob_policy": { "original_capability": "save_photo" },
            "roles": {
                "viewer": {
                    "display_name": "View only",
                    "records": { "albums": ["read"], "photos": ["read"] },
                    "blobs": "read_referenced",
                    "default_capabilities": { "save_photo": false }
                }
            }
        });
        let scopes = vec![
            "albums:write".into(),
            "photos:write".into(),
            "blobs:write_referenced".into(),
            "grants:manage".into(),
        ];

        let manifest = json!({
            "manifest_version": 1,
            "id": "family-photos",
            "display_name": "Family Photos",
            "version": "1.0.0",
            "collections": collections,
            "permissions": scopes,
            "access": policy,
            "pages": { "entry": "index.html" }
        });
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
        api(
            &hub,
            &admin,
            "POST",
            "v1/apps:install",
            Some(json!({
                "files": {
                    "manifest.json": b64(&manifest.to_string()),
                    "index.html": b64("<h1>Photos</h1>")
                }
            })),
        );
        api(&hub, &admin, "POST", "v1/albums?id=al-summer", Some(json!({"title": "Summer"})));
        api(&hub, &admin, "POST", "v1/albums?id=al-winter", Some(json!({"title": "Winter"})));

        // Connect Mom and upload two distinct JPEGs (summer & winter).
        let mom_inv = api(
            &hub,
            &admin,
            "POST",
            "v1/invites",
            Some(json!({ "person": "people/alex", "app": "apps/family-photos" })),
        );
        let mom_link = mom_inv["invite_link"]
            .as_str()
            .unwrap()
            .replace("http://localhost:", "http://127.0.0.1:");
        let mom = Homestead::new(
            AppConfig {
                client_id: String::new(),
                client_name: "Family Photos".into(),
                redirect_uri: "app.familyphotos.test:/oauth".into(),
                scopes: scopes.clone(),
                data_dir: mom_dir.join("copy").to_string_lossy().into(),
                schema_version: 1,
                collections_json: collections.to_string(),
                access_policy_json: policy.to_string(),
                native_links_json: String::new(),
            },
            FileStore::new(mom_dir.join("secrets.json").to_string_lossy().into()),
        )
        .unwrap();
        mom.claim_app_invite(mom_link, Some("Mom Phone".into())).unwrap();

        let summer_src = base.join("summer.jpg");
        let winter_src = base.join("winter.jpg");
        write_test_jpeg(&summer_src, 1000, 600, 17);
        write_test_jpeg(&winter_src, 1000, 600, 93);
        let bl_summer = mom
            .upload_blob_file(summer_src.to_string_lossy().into(), "image/jpeg".into(), None)
            .unwrap();
        let bl_winter = mom
            .upload_blob_file(winter_src.to_string_lossy().into(), "image/jpeg".into(), None)
            .unwrap();
        api(
            &hub,
            &admin,
            "POST",
            "v1/photos?id=ph-summer",
            Some(json!({"album": "albums/al-summer", "blob": bl_summer.path})),
        );
        api(
            &hub,
            &admin,
            "POST",
            "v1/photos?id=ph-winter",
            Some(json!({"album": "albums/al-winter", "blob": bl_winter.path})),
        );

        // Invite Grandma with viewer + save_photo=true on BOTH albums.
        let gm_inv = api(
            &hub,
            &admin,
            "POST",
            "v1/apps/family-photos:inviteGuest",
            Some(json!({
                "id": "grandma",
                "display_name": "Grandma",
                "grants": [
                    { "target": "albums/al-summer", "role": "viewer", "capabilities": { "save_photo": true } },
                    { "target": "albums/al-winter", "role": "viewer", "capabilities": { "save_photo": true } }
                ]
            })),
        );
        let gm_link = gm_inv["invite_link"]
            .as_str()
            .unwrap()
            .replace("http://localhost:", "http://127.0.0.1:");
        let summer_grant_id = gm_inv["grants"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["target"] == "albums/al-summer")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        let grandma = Homestead::new(
            AppConfig {
                client_id: String::new(),
                client_name: "Family Photos".into(),
                redirect_uri: "app.familyphotos.test:/oauth".into(),
                scopes,
                data_dir: gm_dir.join("copy").to_string_lossy().into(),
                schema_version: 1,
                collections_json: collections.to_string(),
                access_policy_json: policy.to_string(),
                native_links_json: String::new(),
            },
            FileStore::new(gm_dir.join("secrets.json").to_string_lossy().into()),
        )
        .unwrap();
        grandma.claim_app_invite(gm_link, Some("Grandma iPad".into())).unwrap();
        grandma.sync().unwrap();
        assert_eq!(grandma.records("photos".into()).unwrap().len(), 2);

        struct Counter(Arc<AtomicU64>);
        impl TransferProgress for Counter {
            fn on_progress(&self, transferred_bytes: u64, _total_bytes: Option<u64>) {
                self.0.store(transferred_bytes, Ordering::SeqCst);
            }
        }

        // 1. Cache miss downloads to disk; cache hit & 304 revalidation avoid re-downloading bytes.
        let miss_bytes = Arc::new(AtomicU64::new(0));
        let summer_thumb = grandma
            .fetch_cached_blob(
                bl_summer.path.clone(),
                "thumb".into(),
                String::new(),
                false,
                Some(Box::new(Counter(miss_bytes.clone()))),
            )
            .unwrap();
        assert!(!summer_thumb.from_cache);
        assert_eq!(summer_thumb.variant, "thumb");
        assert!(summer_thumb.file_path.ends_with(".jpg"));
        assert!(std::path::Path::new(&summer_thumb.file_path).is_file());
        assert_eq!(miss_bytes.load(Ordering::SeqCst), summer_thumb.size_bytes);

        let hit_bytes = Arc::new(AtomicU64::new(0));
        let summer_thumb_hit = grandma
            .fetch_cached_blob(
                bl_summer.path.clone(),
                "thumb".into(),
                String::new(),
                false,
                Some(Box::new(Counter(hit_bytes.clone()))),
            )
            .unwrap();
        assert!(summer_thumb_hit.from_cache);
        assert_eq!(summer_thumb_hit.file_path, summer_thumb.file_path);
        assert_eq!(hit_bytes.load(Ordering::SeqCst), 0);

        let reval_bytes = Arc::new(AtomicU64::new(0));
        let summer_thumb_304 = grandma
            .fetch_cached_blob(
                bl_summer.path.clone(),
                "thumb".into(),
                String::new(),
                true,
                Some(Box::new(Counter(reval_bytes.clone()))),
            )
            .unwrap();
        assert!(summer_thumb_304.from_cache);
        assert_eq!(reval_bytes.load(Ordering::SeqCst), 0);

        // Cache summer original, winter thumb, and winter original as well.
        let summer_orig = grandma
            .fetch_cached_blob(bl_summer.path.clone(), "original".into(), String::new(), false, None)
            .unwrap();
        assert_eq!(summer_orig.variant, "original");
        let winter_thumb = grandma
            .fetch_cached_blob(bl_winter.path.clone(), "thumb".into(), String::new(), false, None)
            .unwrap();
        let winter_orig = grandma
            .fetch_cached_blob(bl_winter.path.clone(), "original".into(), String::new(), false, None)
            .unwrap();
        assert_eq!(grandma.media_cache_stats().unwrap().entry_count, 4);

        // 2. Downgrade Grandma's `save_photo` on Summer ONLY -> sync wipes Summer original, keeps Summer thumb & Winter original!
        api(
            &hub,
            &admin,
            "PATCH",
            &format!("v1/grants/{summer_grant_id}"),
            Some(json!({ "capabilities": { "save_photo": false } })),
        );
        grandma.sync().unwrap();
        assert!(
            grandma.cached_blob(bl_summer.path.clone(), "original".into(), String::new()).unwrap().is_none(),
            "downgraded summer original should be evicted from SQLite"
        );
        assert!(
            !std::path::Path::new(&summer_orig.file_path).exists(),
            "downgraded summer original file should be removed from disk"
        );
        assert!(
            std::path::Path::new(&summer_thumb.file_path).is_file(),
            "summer thumb should remain cached after save_photo downgrade"
        );
        assert!(
            std::path::Path::new(&winter_orig.file_path).is_file(),
            "winter original should remain cached (still permitted)"
        );
        let err = grandma
            .fetch_cached_blob(bl_summer.path.clone(), "original".into(), String::new(), false, None)
            .unwrap_err();
        assert!(matches!(err, HomesteadError::Refused { status: 403, .. }), "{err:?}");

        // 3. Revoke Grandma's Summer album grant completely -> sync wipes Summer thumb too, keeps Winter!
        api(&hub, &admin, "DELETE", &format!("v1/grants/{summer_grant_id}"), None);
        grandma.sync().unwrap();
        assert_eq!(grandma.records("photos".into()).unwrap().len(), 1);
        assert!(
            grandma.cached_blob(bl_summer.path.clone(), "thumb".into(), String::new()).unwrap().is_none(),
            "revoked summer thumb should be purged"
        );
        assert!(
            !std::path::Path::new(&summer_thumb.file_path).exists(),
            "revoked summer thumb file should be deleted from disk"
        );
        assert!(
            std::path::Path::new(&winter_thumb.file_path).is_file()
                && std::path::Path::new(&winter_orig.file_path).is_file()
        );

        // 4. LRU budget eviction: touch winter thumb so it is newer than winter original, then tighten cap.
        let touched = grandma
            .cached_blob(bl_winter.path.clone(), "thumb".into(), String::new())
            .unwrap()
            .unwrap();
        assert_eq!(touched.file_path, winter_thumb.file_path);
        let stats = grandma
            .set_media_cache_max_bytes(winter_thumb.size_bytes + 64)
            .unwrap();
        assert_eq!(stats.entry_count, 1);
        assert!(
            !std::path::Path::new(&winter_orig.file_path).exists(),
            "older winter original should be evicted by LRU"
        );
        assert!(
            std::path::Path::new(&winter_thumb.file_path).is_file(),
            "recently touched winter thumb should survive LRU"
        );

        // 5. Remote connection revocation -> sync receives SignedOut and wipes ALL remaining local media & records!
        let conns = api(&hub, &admin, "GET", "v1/agent-connections", None);
        let gm_conn_id = conns["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["person"] == "people/grandma")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        api(&hub, &admin, "DELETE", &format!("v1/agent-connections/{gm_conn_id}"), None);

        let sync_err = grandma.sync().unwrap_err();
        assert!(matches!(sync_err, HomesteadError::SignedOut { .. }), "{sync_err:?}");
        assert!(grandma.records("photos".into()).unwrap().is_empty());
        assert_eq!(grandma.media_cache_stats().unwrap().entry_count, 0);
        assert!(!std::path::Path::new(&winter_thumb.file_path).exists());

        let _ = std::fs::remove_dir_all(&base);
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn durable_offline_upload_queue_staging_edits_resume_and_failure_isolation() {
    use base64::Engine;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    let (hub, admin) = start_hub().await;
    tokio::task::spawn_blocking(move || {
        let base = std::env::temp_dir().join(format!(
            "homestead-client-upq-{}",
            rand::random::<u64>()
        ));
        let mom_dir = base.join("mom");
        std::fs::create_dir_all(&mom_dir).unwrap();

        let collections = json!([
            { "name": "albums", "fields": [{ "name": "title", "kind": "string", "required": true }] },
            { "name": "photos", "fields": [
                { "name": "album", "kind": "reference", "collection": "albums", "required": true },
                { "name": "blob", "kind": "reference", "collection": "blobs", "required": true },
                { "name": "caption", "kind": "string" }
            ]}
        ]);
        let scopes = vec![
            "albums:write".into(),
            "photos:write".into(),
            "blobs:write".into(),
        ];
        let manifest = json!({
            "manifest_version": 1,
            "id": "family-photos",
            "display_name": "Family Photos",
            "version": "1.0.0",
            "collections": collections,
            "permissions": scopes,
            "pages": { "entry": "index.html" }
        });
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
        api(
            &hub,
            &admin,
            "POST",
            "v1/apps:install",
            Some(json!({
                "files": {
                    "manifest.json": b64(&manifest.to_string()),
                    "index.html": b64("<h1>Photos</h1>")
                }
            })),
        );
        api(&hub, &admin, "POST", "v1/albums?id=al-zoo", Some(json!({"title": "Zoo"})));

        let secrets_path = mom_dir.join("secrets.json");
        let mom_inv = api(
            &hub,
            &admin,
            "POST",
            "v1/invites",
            Some(json!({ "person": "people/alex", "app": "apps/family-photos" })),
        );
        let mom_link = mom_inv["invite_link"]
            .as_str()
            .unwrap()
            .replace("http://localhost:", "http://127.0.0.1:");
        let mom = Homestead::new(
            AppConfig {
                client_id: String::new(),
                client_name: "Family Photos".into(),
                redirect_uri: "app.familyphotos.test:/oauth".into(),
                scopes,
                data_dir: mom_dir.join("copy").to_string_lossy().into(),
                schema_version: 1,
                collections_json: collections.to_string(),
                access_policy_json: String::new(),
            native_links_json: String::new(),
            },
            FileStore::new(secrets_path.to_string_lossy().into()),
        )
        .unwrap();
        mom.claim_app_invite(mom_link, Some("Mom Phone".into())).unwrap();
        mom.sync().unwrap();

        // 1. Stage a photo upload, immediately delete original picker file, verify local preview & durability.
        let picker1 = base.join("picker1.jpg");
        let size1 = write_test_jpeg(&picker1, 640, 480, 11);
        let q1 = mom
            .queue_blob_upload(
                picker1.to_string_lossy().into(),
                "image/jpeg".into(),
                Some("photos".into()),
                Some("blob".into()),
                Some(json!({"album": "albums/al-zoo", "caption": "Lions"}).to_string()),
            )
            .unwrap();
        std::fs::remove_file(&picker1).unwrap();
        assert_eq!(q1.state, "pending");
        assert_eq!(q1.size_bytes, size1);
        assert!(std::path::Path::new(&q1.staged_file_path).is_file());
        assert_eq!(mom.pending_changes().unwrap(), 1);

        let rec1_id = q1.record_id.clone().unwrap();
        let opt_rec = mom.record("photos".into(), rec1_id.clone()).unwrap().unwrap();
        let opt_val: Value = serde_json::from_str(&opt_rec.json).unwrap();
        let pending_ref = format!("pending://{}", q1.id);
        assert_eq!(opt_val["blob"], pending_ref);

        // Local UI can immediately load the staged file via cached_blob("pending://...").
        let preview = mom
            .cached_blob(pending_ref.clone(), "thumb".into(), String::new())
            .unwrap()
            .unwrap();
        assert!(preview.from_cache);
        assert_eq!(preview.file_path, q1.staged_file_path);

        // 2. Queue a second photo and delete its optimistic record before upload -> cancels upload cleanly.
        let picker_cancel = base.join("picker-cancel.jpg");
        write_test_jpeg(&picker_cancel, 320, 240, 22);
        let q_cancel = mom
            .queue_blob_upload(
                picker_cancel.to_string_lossy().into(),
                "image/jpeg".into(),
                Some("photos".into()),
                Some("blob".into()),
                Some(json!({"album": "albums/al-zoo", "caption": "Blurry"}).to_string()),
            )
            .unwrap();
        mom.delete("photos".into(), q_cancel.record_id.unwrap()).unwrap();
        assert!(!std::path::Path::new(&q_cancel.staged_file_path).exists());
        assert_eq!(mom.queued_uploads().unwrap().len(), 1);
        assert_eq!(mom.pending_changes().unwrap(), 1);

        // 3. Flush photo #1 with progress callback -> uploads, commits record, seeds media cache (304!).
        struct Counter(Arc<AtomicU64>);
        impl TransferProgress for Counter {
            fn on_progress(&self, transferred_bytes: u64, _total_bytes: Option<u64>) {
                self.0.store(transferred_bytes, Ordering::SeqCst);
            }
        }
        let up_bytes = Arc::new(AtomicU64::new(0));
        let flush_rep = mom
            .flush_uploads(Some(Box::new(Counter(up_bytes.clone()))))
            .unwrap();
        assert_eq!(flush_rep.completed.len(), 1);
        assert!(flush_rep.failed.is_empty());
        assert_eq!(flush_rep.remaining, 0);
        assert_eq!(up_bytes.load(Ordering::SeqCst), size1);

        let done1 = &flush_rep.completed[0];
        let synced_rec1 = mom.record("photos".into(), rec1_id.clone()).unwrap().unwrap();
        assert!(!synced_rec1.etag.is_empty());
        let synced_val1: Value = serde_json::from_str(&synced_rec1.json).unwrap();
        assert_eq!(synced_val1["blob"], done1.blob.path);
        assert!(!std::path::Path::new(&q1.staged_file_path).exists());

        // Uploaded original was seeded directly into media_cache with matching ETag -> 304 Not Modified!
        let reval_bytes = Arc::new(AtomicU64::new(0));
        let seeded = mom
            .fetch_cached_blob(
                done1.blob.path.clone(),
                "original".into(),
                String::new(),
                true,
                Some(Box::new(Counter(reval_bytes.clone()))),
            )
            .unwrap();
        assert!(seeded.from_cache);
        assert_eq!(reval_bytes.load(Ordering::SeqCst), 0);

        // 4. Offline caption edit on queued photo -> sync() uploads photo first, then PATCHes caption!
        let saved_secrets = std::fs::read_to_string(&secrets_path).unwrap();
        let offline_secrets = saved_secrets.replace(&hub, "http://127.0.0.1:1");
        std::fs::write(&secrets_path, &offline_secrets).unwrap();

        let picker2 = base.join("picker2.jpg");
        write_test_jpeg(&picker2, 500, 400, 33);
        let q2 = mom
            .queue_blob_upload(
                picker2.to_string_lossy().into(),
                "image/jpeg".into(),
                Some("photos".into()),
                Some("blob".into()),
                Some(json!({"album": "albums/al-zoo", "caption": "Draft"}).to_string()),
            )
            .unwrap();
        std::fs::remove_file(&picker2).unwrap();
        let rec2_id = q2.record_id.clone().unwrap();
        mom.update("photos".into(), rec2_id.clone(), json!({"caption": "Sleepy Lions"}).to_string())
            .unwrap();
        assert!(matches!(mom.sync(), Err(HomesteadError::Unreachable { .. })));
        assert_eq!(mom.pending_changes().unwrap(), 2);

        // Back online! sync() drains upload_queue before outbox so caption PATCH succeeds.
        std::fs::write(&secrets_path, &saved_secrets).unwrap();
        let rep = mom.sync().unwrap();
        assert!(rep.refused.is_empty(), "{rep:?}");
        assert_eq!(mom.pending_changes().unwrap(), 0);
        let remote_rec2 = api(&hub, &admin, "GET", &format!("v1/photos/{rec2_id}"), None);
        assert_eq!(remote_rec2["caption"], "Sleepy Lions");
        assert!(remote_rec2["blob"].as_str().unwrap().starts_with("blobs/"));

        // 5. Failure isolation + checkpointed uploaded_blob + retry_upload + cancel_upload.
        let picker_bad = base.join("picker-bad.jpg");
        let picker_good = base.join("picker-good.jpg");
        write_test_jpeg(&picker_bad, 300, 300, 44);
        write_test_jpeg(&picker_good, 300, 300, 55);
        // Missing required `album` field -> blob uploads, then record creation returns 400!
        let q_bad = mom
            .queue_blob_upload(
                picker_bad.to_string_lossy().into(),
                "image/jpeg".into(),
                Some("photos".into()),
                Some("blob".into()),
                Some(json!({"caption": "Missing album"}).to_string()),
            )
            .unwrap();
        let q_good = mom
            .queue_blob_upload(
                picker_good.to_string_lossy().into(),
                "image/jpeg".into(),
                Some("photos".into()),
                Some("blob".into()),
                Some(json!({"album": "albums/al-zoo", "caption": "Giraffes"}).to_string()),
            )
            .unwrap();
        let rep = mom.flush_uploads(None).unwrap();
        assert_eq!(rep.failed.len(), 1, "{rep:?}");
        assert_eq!(rep.completed.len(), 1, "{rep:?}");
        assert_eq!(rep.completed[0].upload_id, q_good.id);
        assert_eq!(rep.remaining, 0);

        // Bad item stayed in failed state with `uploaded_blob_path` checkpoint preserved.
        let remaining_list = mom.queued_uploads().unwrap();
        assert_eq!(remaining_list.len(), 1);
        assert_eq!(remaining_list[0].id, q_bad.id);
        assert_eq!(remaining_list[0].state, "failed");
        assert!(remaining_list[0].uploaded_blob_path.is_some());
        assert!(remaining_list[0].last_error.is_some());
        assert!(mom.record("photos".into(), q_bad.record_id.clone().unwrap()).unwrap().is_none());

        // retry_upload transitions straight to `uploaded` (skipping re-upload of the blob) and restores optimistic record.
        let retried = mom.retry_upload(q_bad.id.clone()).unwrap();
        assert_eq!(retried.state, "uploaded");
        assert!(retried.uploaded_blob_path.is_some());
        assert!(mom.record("photos".into(), q_bad.record_id.clone().unwrap()).unwrap().is_some());

        // cancel_upload cleans up queue entry, staged file, and optimistic record.
        assert!(mom.cancel_upload(q_bad.id.clone()).unwrap());
        assert!(mom.queued_uploads().unwrap().is_empty());
        assert!(!std::path::Path::new(&q_bad.staged_file_path).exists());
        assert!(mom.record("photos".into(), q_bad.record_id.unwrap()).unwrap().is_none());

        let _ = std::fs::remove_dir_all(&base);
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multi_device_member_identity_universal_links_handoff_and_guest_mtls_enrollment() {
    use base64::Engine;

    let (hub, admin) = start_hub().await;
    tokio::task::spawn_blocking(move || {
        let base = std::env::temp_dir().join(format!(
            "homestead-client-onboard-{}",
            rand::random::<u64>()
        ));
        let mom_dir = base.join("mom");
        let dad_dir = base.join("dad");
        let gm_dir = base.join("grandma");
        std::fs::create_dir_all(&mom_dir).unwrap();
        std::fs::create_dir_all(&dad_dir).unwrap();
        std::fs::create_dir_all(&gm_dir).unwrap();

        let dad_token = person(&hub, &admin, "dad");

        let collections = json!([
            { "name": "albums", "fields": [{ "name": "title", "kind": "string", "required": true }] },
            { "name": "photos", "fields": [
                { "name": "album", "kind": "reference", "collection": "albums", "required": true },
                { "name": "caption", "kind": "string" }
            ]}
        ]);
        let policy = json!({
            "member_default": "write",
            "inheritance": [
                { "collection": "photos", "via_field": "album", "target": "albums" }
            ],
            "capabilities": [
                { "id": "save_photo", "display_name": "Save original", "default": false }
            ],
            "roles": {
                "viewer": {
                    "display_name": "View only",
                    "records": { "albums": ["read"], "photos": ["read"] },
                    "blobs": "read_referenced",
                    "default_capabilities": { "save_photo": false }
                }
            }
        });
        let native_links = json!({
            "ios_app_id": "ABCDE12345.com.ellis.familyphotos",
            "android_package": "com.ellis.familyphotos",
            "android_sha256_cert_fingerprints": [
                "aa11bb22cc33dd44ee55ff6600112233445566778899aabbccddeeff00112233"
            ],
            "ios_store_url": "https://apps.apple.com/app/id999999",
            "android_store_url": "https://play.google.com/store/apps/details?id=com.ellis.familyphotos"
        });
        let scopes = vec![
            "albums:write".into(),
            "photos:write".into(),
            "grants:manage".into(),
            "invites:create_guest".into(),
        ];

        // 1. Before approval, well-known Universal Links / App Links are empty.
        let aasa_empty: Value = ureq::get(&format!("{hub}/.well-known/apple-app-site-association"))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(aasa_empty["applinks"]["details"].as_array().unwrap().len(), 0);
        let asset_empty: Value = ureq::get(&format!("{hub}/.well-known/assetlinks.json"))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(asset_empty.as_array().unwrap().len(), 0);

        // 2. Mom signs in with zero website (`client_id: ""`), registers & approves Family Photos!
        let mom = Homestead::new(
            AppConfig {
                client_id: String::new(),
                client_name: "Family Photos".into(),
                redirect_uri: "app.familyphotos:/oauth".into(),
                scopes: scopes.clone(),
                data_dir: mom_dir.join("copy").to_string_lossy().into(),
                schema_version: 1,
                collections_json: collections.to_string(),
                access_policy_json: policy.to_string(),
                native_links_json: native_links.to_string(),
            },
            FileStore::new(mom_dir.join("secrets.json").to_string_lossy().into()),
        )
        .unwrap();
        let mom_url = mom.start_sign_in(hub.clone()).unwrap();
        // Before Mom actually approves, AASA must STILL be empty (unauthenticated /oauth/register cannot publish!).
        let aasa_before: Value = ureq::get(&format!("{hub}/.well-known/apple-app-site-association"))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(aasa_before["applinks"]["details"].as_array().unwrap().len(), 0);

        let mom_back = approve_in_browser(&hub, &mom_url, &admin);
        assert!(matches!(
            mom.finish_sign_in(mom_back).unwrap(),
            Status::Connected { .. }
        ));
        mom.sync().unwrap();

        let approvals = api(&hub, &admin, "GET", "v1/app-approvals", None);
        assert_eq!(approvals["results"].as_array().unwrap().len(), 1);
        let app_id = approvals["results"][0]["app_key"]
            .as_str()
            .unwrap()
            .to_string();

        // After approval, AASA claims BOTH `/apps/{app_id}/i/*` and `/i/*` (single iOS app),
        // and `assetlinks.json` serves normalized uppercase Android SHA-256 fingerprint!
        let aasa: Value = ureq::get(&format!("{hub}/.well-known/apple-app-site-association"))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        let details = aasa["applinks"]["details"].as_array().unwrap();
        assert_eq!(details.len(), 1);
        assert_eq!(details[0]["appIDs"][0], "ABCDE12345.com.ellis.familyphotos");
        let comps: Vec<&str> = details[0]["components"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["/"].as_str())
            .collect();
        assert!(comps.contains(&format!("/apps/{app_id}/i/*").as_str()), "{comps:?}");
        assert!(comps.contains(&"/i/*"), "{comps:?}");

        let assets: Value = ureq::get(&format!("{hub}/.well-known/assetlinks.json"))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(assets.as_array().unwrap().len(), 1);
        assert_eq!(assets[0]["target"]["package_name"], "com.ellis.familyphotos");
        assert_eq!(
            assets[0]["target"]["sha256_cert_fingerprints"][0],
            "AA:11:BB:22:CC:33:DD:44:EE:55:FF:66:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33"
        );

        // Installing a second iOS app switches AASA to unambiguous per-app `/apps/{id}/i/*` only.
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
        let second_manifest = json!({
            "manifest_version": 1,
            "id": "second-ios-app",
            "display_name": "Second App",
            "version": "1.0.0",
            "permissions": ["albums:read"],
            "native_links": {
                "ios_app_id": "ABCDE12345.com.ellis.second",
                "url_scheme": "app.second"
            }
        });
        api(
            &hub,
            &admin,
            "POST",
            "v1/apps:install",
            Some(json!({ "files": { "manifest.json": b64(&second_manifest.to_string()) } })),
        );
        let aasa2: Value = ureq::get(&format!("{hub}/.well-known/apple-app-site-association"))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        let details2 = aasa2["applinks"]["details"].as_array().unwrap();
        assert_eq!(details2.len(), 2);
        for d in details2 {
            let paths: Vec<&str> = d["components"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|c| c["/"].as_str())
                .collect();
            assert!(!paths.contains(&"/i/*"), "multi-app AASA must not ambiguate /i/*: {paths:?}");
            assert!(paths[0].starts_with("/apps/") && paths[0].ends_with("/i/*"));
        }
        // Uninstalling the second app removes it from AASA cleanly.
        api(&hub, &admin, "DELETE", "v1/apps/second-ios-app", None);
        let aasa_after_del: Value = ureq::get(&format!("{hub}/.well-known/apple-app-site-association"))
            .call()
            .unwrap()
            .into_json()
            .unwrap();
        assert_eq!(aasa_after_del["applinks"]["details"].as_array().unwrap().len(), 1);

        // Mom creates an album & photo.
        mom.create("albums".into(), json!({"id": "al-beach", "title": "Beach"}).to_string())
            .unwrap();
        mom.create(
            "photos".into(),
            json!({"id": "ph-beach", "album": "albums/al-beach", "caption": "Waves"}).to_string(),
        )
        .unwrap();
        mom.sync().unwrap();

        // 3. Dad signs in on a SECOND phone (empty SecureStore, zero website `client_id: ""`, non-admin member!).
        //    Multi-device deduplication binds straight to Mom's approved app with zero admin re-approval!
        let dad = Homestead::new(
            AppConfig {
                client_id: String::new(),
                client_name: "Family Photos".into(),
                redirect_uri: "app.familyphotos:/oauth".into(),
                scopes: scopes.clone(),
                data_dir: dad_dir.join("copy").to_string_lossy().into(),
                schema_version: 1,
                collections_json: collections.to_string(),
                access_policy_json: policy.to_string(),
                native_links_json: native_links.to_string(),
            },
            FileStore::new(dad_dir.join("secrets.json").to_string_lossy().into()),
        )
        .unwrap();
        let dad_url = dad.start_sign_in(hub.clone()).unwrap();
        let dad_back = approve_in_browser(&hub, &dad_url, &dad_token);
        let dad_status = dad.finish_sign_in(dad_back).unwrap();
        assert!(
            matches!(dad_status, Status::Connected { ref person, .. } if person == "people/dad"),
            "Dad should connect immediately without re-approval: {dad_status:?}"
        );
        // Still only ONE household app approval!
        let approvals_after = api(&hub, &admin, "GET", "v1/app-approvals", None);
        assert_eq!(approvals_after["results"].as_array().unwrap().len(), 1);
        dad.sync().unwrap();
        assert_eq!(dad.records("albums".into()).unwrap().len(), 1);
        assert_eq!(dad.records("photos".into()).unwrap().len(), 1);
        assert_eq!(dad.records("photos".into()).unwrap()[0].id, "ph-beach");

        // 4. Mom invites Grandma -> gets BOTH `invite_link` and `app_invite_link`;
        //    `/i/{id}` and `/apps/{app_id}/i/{id}` render native handoff HTML;
        //    Grandma claims via the custom-scheme handoff URL AND auto-enrolls mTLS client cert!
        let inv = api(
            &hub,
            &admin,
            "POST",
            &format!("v1/apps/{app_id}:inviteGuest"),
            Some(json!({
                "id": "grandma",
                "display_name": "Grandma",
                "grants": [{ "target": "albums/al-beach", "role": "viewer" }]
            })),
        );
        let inv_id = inv["invite"]["id"].as_str().unwrap().to_string();
        let app_invite_link = inv["app_invite_link"]
            .as_str()
            .unwrap()
            .replace("http://localhost:", "http://127.0.0.1:");
        assert!(
            app_invite_link.contains(&format!("/apps/{app_id}/i/{inv_id}#")),
            "{app_invite_link}"
        );

        let landing_html = ureq::get(&format!("{hub}/apps/{app_id}/i/{inv_id}"))
            .call()
            .unwrap()
            .into_string()
            .unwrap();
        assert!(landing_html.contains("Open in Family Photos"), "{landing_html}");
        assert!(landing_html.contains("app.familyphotos"), "{landing_html}");
        assert!(landing_html.contains("https://apps.apple.com/app/id999999"), "{landing_html}");
        assert!(landing_html.contains("Copy invite link"), "{landing_html}");
        // Must NOT leak the invite secret in server-rendered HTML!
        assert!(!landing_html.contains(inv["secret"].as_str().unwrap()));

        // Simulate tapping "Open in Family Photos" -> custom-scheme handoff URL!
        let enc_url: String = app_invite_link
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect();
        let handoff_url = format!("app.familyphotos:/invite?url={enc_url}");

        let gm_secrets_path = gm_dir.join("secrets.json");
        let grandma = Homestead::new(
            AppConfig {
                client_id: String::new(),
                client_name: "Family Photos".into(),
                redirect_uri: "app.familyphotos:/oauth".into(),
                scopes,
                data_dir: gm_dir.join("copy").to_string_lossy().into(),
                schema_version: 1,
                collections_json: collections.to_string(),
                access_policy_json: policy.to_string(),
                native_links_json: native_links.to_string(),
            },
            FileStore::new(gm_secrets_path.to_string_lossy().into()),
        )
        .unwrap();
        let gm_status = grandma
            .claim_app_invite(handoff_url, Some("Grandma iPad".into()))
            .unwrap();
        assert!(
            matches!(gm_status, Status::Connected { ref person, .. } if person == "people/grandma"),
            "{gm_status:?}"
        );
        grandma.sync().unwrap();
        assert_eq!(grandma.records("photos".into()).unwrap().len(), 1);

        // Grandma's invite claim automatically enrolled an mTLS device certificate bound to her connection!
        let gm_saved: Value =
            serde_json::from_slice(&std::fs::read(&gm_secrets_path).unwrap()).unwrap();
        assert!(gm_saved["homestead.mtls"].is_string(), "{gm_saved}");
        let certs = api(&hub, &admin, "GET", "v1/homestead/front-door/client-certs", None);
        let gm_cert = certs["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["person"] == "people/grandma")
            .expect("expected mTLS client cert issued for Grandma");
        assert_eq!(gm_cert["active"], true);
        let gm_cert_id = gm_cert["id"].as_str().unwrap().to_string();

        // Revoking Grandma's connection immediately revokes her mTLS client cert too!
        let conns = api(&hub, &admin, "GET", "v1/agent-connections", None);
        let gm_conn_id = conns["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["person"] == "people/grandma")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        api(&hub, &admin, "DELETE", &format!("v1/agent-connections/{gm_conn_id}"), None);
        let certs_after = api(&hub, &admin, "GET", "v1/homestead/front-door/client-certs", None);
        let gm_cert_after = certs_after["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == gm_cert_id)
            .unwrap();
        assert_eq!(gm_cert_after["active"], false);

        let _ = std::fs::remove_dir_all(&base);
    })
    .await
    .unwrap();
}




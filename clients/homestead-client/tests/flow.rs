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

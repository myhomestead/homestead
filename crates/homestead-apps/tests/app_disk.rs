//! Integration tests for live on-disk app storage, configurable apps directory,
//! live TSX recompilation, live handler updates, manifest sync, and Agent Skills.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use homestead_core::Store;
use homestead_apps::frontdoor::FrontDoorClient;
use homestead_apps::{router_shared, Config, Hub};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

fn b64(s: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(s.as_bytes())
}

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    host: Option<&str>,
    token: Option<&str>,
    body: Option<Value>,
    extra_headers: &[(&str, &str)],
) -> (StatusCode, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(h) = host {
        builder = builder.header("host", h);
    }
    if let Some(t) = token {
        builder = builder.header("authorization", format!("Bearer {t}"));
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req = match body {
        Some(v) => builder
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

fn temp_dir(label: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "homestead-hub-appdisk-{label}-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn live_tsx_and_handler_edits_on_disk_work_immediately_and_settings_relocate() {
    let root = temp_dir("live-hub");
    let initial_workspace = root.join("homestead");
    let db = initial_workspace.join("data/homestead.db");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let store = Store::open_with_apps_dir(&db, initial_workspace.clone()).unwrap();
    let admin = store
        .complete_setup("Ellis", "alex", "Alex")
        .unwrap()
        .token;

    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let app = router_shared(hub.clone());

    // 1. Check GET /v1/homestead/app-storage-settings
    let (status, text) = send(
        &app,
        "GET",
        "/v1/homestead/app-storage-settings",
        None,
        Some(&admin),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let settings: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(settings["folder"], initial_workspace.to_string_lossy().as_ref());
    assert_eq!(settings["workspace_dir"], initial_workspace.to_string_lossy().as_ref());
    assert_eq!(settings["apps_dir"], initial_workspace.join("apps").to_string_lossy().as_ref());
    assert_eq!(settings["is_custom"], false);
    assert_eq!(settings["skills"].as_array().unwrap().len(), 3);

    // 2. Install an app with a TSX page and a QuickJS handler
    let manifest = json!({
        "manifest_version": 1,
        "id": "notes",
        "display_name": "Notes",
        "version": "1.0.0",
        "permissions": ["people:read"],
        "pages": {"entry": "index.html"},
        "handlers": [{"id": "ping", "file": "handlers/ping.js", "from_pages": true}]
    });
    let bundle = json!({
        "files": {
            "manifest.json": b64(&manifest.to_string()),
            "index.html": b64("<script type=\"module\" src=\"./App.tsx\"></script>"),
            "App.tsx": b64("export const Greeting = () => <div>Hello v1</div>;"),
            "handlers/ping.js": b64("function run() { return { msg: 'pong-v1' }; }")
        }
    });
    let (status, text) = send(
        &app,
        "POST",
        "/v1/apps:install",
        None,
        Some(&admin),
        Some(bundle),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");

    // Verify IDE files, live workspace schema.json, .mcp.json & skills exist on disk.
    let notes_dir = initial_workspace.join("apps/notes");
    assert!(notes_dir.join(".homestead/homestead.d.ts").is_file());
    assert!(notes_dir.join(".homestead/modules.d.ts").is_file());
    assert!(notes_dir.join("tsconfig.json").is_file());
    assert!(initial_workspace.join("README.md").is_file());
    assert!(initial_workspace.join(".gitignore").is_file());
    assert!(initial_workspace.join(".homestead/AGENTS.md").is_file());
    assert!(initial_workspace.join(".homestead/schema.json").is_file());
    assert!(initial_workspace.join(".homestead/homestead.d.ts").is_file());
    assert!(initial_workspace.join(".mcp.json").is_file());
    assert!(initial_workspace.join(".cursor/mcp.json").is_file());
    assert!(initial_workspace
        .join(".agents/skills/homestead-edit-app/SKILL.md")
        .is_file());

    // 2a. Creating a custom collection via POST /v1/types immediately refreshes workspace schema & types.
    let (status, type_text) = send(
        &app,
        "POST",
        "/v1/types",
        None,
        Some(&admin),
        Some(json!({
            "name": "bookmarks",
            "description": "Household saved links",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "url", "kind": "string", "required": true}
            ]
        })),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{type_text}");
    let schema_text =
        std::fs::read_to_string(initial_workspace.join(".homestead/schema.json")).unwrap();
    assert!(
        schema_text.contains("\"bookmarks\""),
        "schema.json should refresh after POST /v1/types: {schema_text}"
    );
    let dts_text =
        std::fs::read_to_string(initial_workspace.join(".homestead/homestead.d.ts")).unwrap();
    assert!(
        dts_text.contains("interface Bookmark"),
        "homestead.d.ts should refresh after POST /v1/types"
    );

    // 2b. Drop a brand-new app folder into apps/ -> auto-discovered, previewed & installed!
    let chores_dir = initial_workspace.join("apps/chores");
    std::fs::create_dir_all(&chores_dir).unwrap();
    std::fs::write(
        chores_dir.join("manifest.json"),
        json!({
            "manifest_version": 1,
            "id": "chores",
            "display_name": "Chores",
            "version": "1.0.0",
            "permissions": ["people:read"],
            "pages": {"entry": "index.html"}
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(chores_dir.join("index.html"), "<h1>Chores</h1>").unwrap();

    let (status, disc_text) = send(
        &app,
        "GET",
        "/v1/apps/local-discovered",
        None,
        Some(&admin),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{disc_text}");
    let disc: Value = serde_json::from_str(&disc_text).unwrap();
    assert_eq!(disc["results"].as_array().unwrap().len(), 1);
    assert_eq!(disc["results"][0]["id"], "chores");

    let (status, pl_text) = send(
        &app,
        "POST",
        "/v1/apps/chores:previewLocal",
        None,
        Some(&admin),
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{pl_text}");
    let (status, il_text) = send(
        &app,
        "POST",
        "/v1/apps/chores:installLocal",
        None,
        Some(&admin),
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{il_text}");

    // 3. Fetch compiled TSX page v1
    let (status, js_v1) = send(
        &app,
        "GET",
        "/App.tsx",
        Some("notes.apps.localhost:8787"),
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{js_v1}");
    assert!(js_v1.contains("Hello v1"), "{js_v1}");

    // 4. Edit App.tsx and handlers/ping.js directly on disk -> IMMEDIATELY LIVE!
    std::fs::write(
        notes_dir.join("App.tsx"),
        "export const Greeting = () => <div>Hello LIVE from disk</div>;",
    )
    .unwrap();
    std::fs::write(
        notes_dir.join("handlers/ping.js"),
        "function run() { return { msg: 'pong-live' }; }",
    )
    .unwrap();

    let (status, js_live) = send(
        &app,
        "GET",
        "/App.tsx",
        Some("notes.apps.localhost:8787"),
        None,
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{js_live}");
    assert!(js_live.contains("Hello LIVE from disk"), "{js_live}");

    let (status, run_text) = send(
        &app,
        "POST",
        "/v1/apps/notes:runHandler",
        None,
        Some(&admin),
        Some(json!({"handler": "ping"})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{run_text}");
    let run_val: Value = serde_json::from_str(&run_text).unwrap();
    assert_eq!(run_val["result"]["msg"], "pong-live");

    // 5. Edit manifest.json on disk -> surfaces disk_status.manifest_changed & syncs cleanly
    let mut updated_manifest = manifest.clone();
    updated_manifest["display_name"] = json!("Family Notes");
    std::fs::write(
        notes_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&updated_manifest).unwrap(),
    )
    .unwrap();

    let (status, app_text) = send(
        &app,
        "GET",
        "/v1/apps/notes",
        None,
        Some(&admin),
        None,
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{app_text}");
    let app_val: Value = serde_json::from_str(&app_text).unwrap();
    assert_eq!(app_val["disk_path"], notes_dir.to_string_lossy().as_ref());
    assert_eq!(app_val["disk_status"]["modified_on_disk"], true);
    assert_eq!(app_val["disk_status"]["manifest_changed"], true);

    let (status, preview_text) = send(
        &app,
        "POST",
        "/v1/apps/notes:previewSyncFromDisk",
        None,
        Some(&admin),
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{preview_text}");
    let preview_val: Value = serde_json::from_str(&preview_text).unwrap();
    assert_eq!(preview_val["version"], "1.0.1");
    assert_eq!(preview_val["display_name"], "Family Notes");

    let (status, sync_text) = send(
        &app,
        "POST",
        "/v1/apps/notes:syncFromDisk",
        None,
        Some(&admin),
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sync_text}");
    let synced_val: Value = serde_json::from_str(&sync_text).unwrap();
    assert_eq!(synced_val["version"], "1.0.1");
    assert_eq!(synced_val["display_name"], "Family Notes");

    // 6. Relocate workspace folder via PATCH /v1/homestead/app-storage-settings
    let relocated = root.join("relocated-homestead");
    let (status, patch_text) = send(
        &app,
        "PATCH",
        "/v1/homestead/app-storage-settings",
        None,
        Some(&admin),
        Some(json!({"folder": relocated.to_string_lossy()})),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patch_text}");
    let patched: Value = serde_json::from_str(&patch_text).unwrap();
    assert_eq!(patched["folder"], relocated.to_string_lossy().as_ref());
    assert_eq!(patched["is_custom"], true);
    assert!(relocated.join("apps/notes/App.tsx").is_file());
    assert!(relocated
        .join(".agents/skills/homestead-build-app/SKILL.md")
        .is_file());

    // 7. PATCH /v1/homestead/app-storage-settings is blocked over the remote front door!
    let mut fd_req = Request::builder()
        .method("PATCH")
        .uri("/v1/homestead/app-storage-settings")
        .header("host", "ellis.myhomestead.dev")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"folder": initial_workspace.to_string_lossy()}).to_string(),
        ))
        .unwrap();
    fd_req
        .extensions_mut()
        .insert(FrontDoorClient("203.0.113.42".into()));
    let fd_res = app.clone().oneshot(fd_req).await.unwrap();
    let fd_status = fd_res.status();
    let fd_bytes = fd_res.into_body().collect().await.unwrap().to_bytes();
    let fd_text = String::from_utf8_lossy(&fd_bytes);
    assert_eq!(fd_status, StatusCode::FORBIDDEN, "{fd_text}");

    let _ = std::fs::remove_dir_all(&root);
}

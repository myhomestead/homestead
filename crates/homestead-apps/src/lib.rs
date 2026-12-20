//! Homestead private software app platform.
//!
//! Embeds [`homebase_server`] via its public extension hooks, layering OXC
//! zero-build TSX compilation, QuickJS zero-network handlers, preview sandboxes,
//! GitHub App Registry, Guest Surfaces, and MCP App Builder tools on top.

pub mod app_pages;
pub mod bundler;
pub mod mcp_ext;
pub mod registry;
pub mod runtime;
pub mod sandboxes;
pub mod serve;
pub mod surfaces;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::DefaultBodyLimit;
use axum::routing::{any, delete, get, post};
use axum::Router;
use homebase_server::auth::{authorize_page_action, field};
use homebase_server::library::BoxFuture;
use homestead_core::{Error, Principal};
use serde_json::{json, Value};

pub use homebase_server::*;
pub use mcp_ext::TOOL_NAMES;

/// Per-instance Homestead app platform state stored inside `Hub::extensions`.
#[derive(Default)]
pub struct HomesteadState {
    pub runtime: runtime::Runtime,
    pub sandboxes: sandboxes::Sandboxes,
    pub(crate) registry_cache: Mutex<Option<registry::CachedRegistry>>,
}

/// Retrieves (or lazily initializes) the [`HomesteadState`] attached to `hub`.
pub fn homestead_state(hub: &Hub) -> Arc<HomesteadState> {
    if let Some(s) = hub.extensions.get_state::<HomesteadState>() {
        return s;
    }
    let state = Arc::new(HomesteadState::default());
    hub.extensions.set_state(Arc::clone(&state));
    state
}

struct RuntimeTriggerHook;

impl LocalAfterChangeHook for RuntimeTriggerHook {
    fn on_record_change<'a>(
        &'a self,
        hb: HomebaseHandle,
        event: RecordEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let hub = hb.hub();
            let state = homestead_state(hub);
            state.runtime.record_changed_at_depth(
                hub,
                event.op,
                &event.record,
                &event.principal,
                event.trigger_depth,
            );
        })
    }
}

/// Idempotently attaches all Homestead app platform extensions (routes, host fallback,
/// preview-host routing, QuickJS runtime triggers/scheduler, Guest Surfaces blob access,
/// `:runHandler` / `:publishSurface` app methods, and MCP builder tools) to `hub`.
pub fn attach(hub: &Arc<Hub>) -> Arc<HomesteadState> {
    if let Some(existing) = hub.extensions.get_state::<HomesteadState>() {
        return existing;
    }
    let state = Arc::new(HomesteadState::default());
    hub.extensions.set_state(Arc::clone(&state));
    if let Err(e) = hub
        .store
        .ensure_default_signup_mode(homestead_core::SignupMode::InviteOnly)
    {
        eprintln!("homestead auth settings init warning: {e}");
    }
    hub.extensions.set_capability("apps", true);
    hub.extensions.set_capability("registry", true);
    hub.extensions.set_capability("surfaces", true);
    hub.extensions.set_capability("sandboxes", true);

    // Mount Homestead HTTP routes alongside Homebase's AEP routes.
    hub.extensions.add_router_factory(Arc::new(|hb| {
        let hub = Arc::clone(hb.hub());
        Router::new()
            .route(
                "/v1/homestead/app-storage-settings",
                get(auth::get_app_storage_settings).patch(auth::set_app_storage_settings),
            )
            .route("/v1/examples", get(auth::list_examples))
            .route("/v1/registry", get(registry::list))
            .route("/v1/registry/{id}", post(registry::method))
            .route(
                "/v1/homestead/registry-settings",
                get(registry::get_settings).patch(registry::set_settings),
            )
            .route("/v1/shares", get(surfaces::list))
            .route(
                "/v1/shares/{id}",
                get(surfaces::get)
                    .delete(surfaces::revoke)
                    .post(surfaces::method),
            )
            .route("/i/{invite}", get(surfaces::landing))
            .route(
                "/v1/sandboxes",
                get(sandboxes::list).post(sandboxes::create),
            )
            .route(
                "/v1/sandboxes/{id}",
                delete(sandboxes::delete).post(sandboxes::method),
            )
            .route("/sandboxes/{id}/{*rest}", any(sandboxes::proxy))
            .route(
                "/v1/apps/local-discovered",
                get(auth::list_local_discovered_apps),
            )
            .route(
                "/v1/apps:install",
                post(auth::install).layer(DefaultBodyLimit::max(BUNDLE_BODY_LIMIT)),
            )
            .route("/v1/apps:installExample", post(auth::install_example))
            .route(
                "/v1/apps:previewInstall",
                post(auth::preview_install).layer(DefaultBodyLimit::max(BUNDLE_BODY_LIMIT)),
            )
            .route("/v1/apps/{id}/versions", get(auth::list_app_versions))
            .route("/v1/apps/{id}/runs", get(auth::list_app_runs))
            .route(
                "/v1/apps/{id}/state",
                get(auth::get_app_state).patch(auth::patch_app_state),
            )
            .with_state(hub)
    }));

    // Preview sandbox host interceptor (`{app}--{sandbox}.apps.{host}`).
    hub.extensions
        .add_request_interceptor(Arc::new(|hb, req| {
            Box::pin(async move { sandboxes::intercept_preview_host(hb.hub(), req).await })
        }));

    // App-origin serving fallback (`{app}.apps.{host}` -> live OXC/SDK pages; else Console).
    hub.extensions.set_host_fallback(Arc::new(|hb| {
        let hub = Arc::clone(hb.hub());
        Router::new().fallback(app_pages::fallback).with_state(hub)
    }));

    // Guest Surfaces blob download authorization.
    hub.extensions
        .add_blob_authorizer(Arc::new(|hb, who, blob_path| {
            surfaces::share_allows_file(hb.hub(), who, blob_path)
        }));

    // Custom app methods: `:runHandler` and `:publishSurface`.
    hub.extensions
        .add_app_method_handler(Arc::new(|hb, who, id, method, body| {
            Box::pin(async move {
                let hub = Arc::clone(hb.hub());
                match method.as_str() {
                    "runHandler" => Some(handle_run_handler(hub, who, id, body).await),
                    "publishSurface" => Some(handle_publish_surface(hub, who, id, body)),
                    _ => None,
                }
            })
        }));

    // QuickJS reactive trigger dispatch after committed record changes.
    hub.extensions.add_after_hook(Arc::new(RuntimeTriggerHook));

    // MCP App Builder tools, docs, examples, and prompts.
    hub.extensions
        .add_mcp_extension(Arc::new(mcp_ext::HomesteadMcpExtension));

    // Refresh IDE TypeScript definitions whenever collection schemas change.
    hub.extensions.add_schema_observer(Arc::new(|hb| {
        homebase_server::pages::refresh_all_app_ide_files(hb.hub());
    }));

    // Start the QuickJS background worker pool and cron scheduler on router initialization.
    hub.extensions.add_startup_hook(Arc::new(|hb| {
        Box::pin(async move {
            runtime::start(Arc::clone(hb.hub()));
        })
    }));

    homebase_server::pages::refresh_all_app_ide_files(hub);
    state
}

async fn handle_run_handler(
    hub: Arc<Hub>,
    who: Principal,
    id: String,
    body: axum::body::Bytes,
) -> ApiResult {
    let page_person = match &who {
        Principal::App {
            id: app,
            person: Some(p),
            ..
        } if app == &id => Some(p.clone()),
        _ => {
            who.require_admin()?;
            None
        }
    };
    let body = parse_json(&body)?;
    let handler = field(&body, "handler")?.to_string();
    let input = body.get("input").cloned().unwrap_or(Value::Null);
    let mut event = json!({"type": "call", "input": input});
    if let Some((p, _)) = &page_person {
        event["person"] = format!("people/{p}").into();
    }
    let run = tokio::task::spawn_blocking(move || {
        runtime::run_handler_as(&hub, &id, &handler, event, page_person)
    })
    .await
    .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
    ok_json(run)
}

fn handle_publish_surface(
    hub: Arc<Hub>,
    who: Principal,
    id: String,
    body: axum::body::Bytes,
) -> ApiResult {
    authorize_page_action(&hub, &who, &id, "publishSurface")?;
    let body = parse_json(&body)?;
    let surface = field(&body, "surface")?;
    ok_json(surfaces::publish_from_app(&hub, &who, surface, &body)?)
}

/// Builds a [`Homebase`] instance configured with Homestead's household defaults
/// (`SignupMode::InviteOnly`, app platform extensions, QuickJS runtime, OXC TSX
/// bundler, App Registry, Preview Sandboxes, Guest Surfaces, and MCP App Builder).
pub fn build(config: HomebaseConfig) -> Result<Homebase, String> {
    let hb = Homebase::builder(config)
        .with_default_signup_mode(homestead_core::SignupMode::InviteOnly)
        .build()?;
    attach(hb.handle().hub());
    Ok(hb)
}

/// Builds the full Homestead router (attaching all Homestead app platform extensions).
pub fn router(hub: Hub) -> Router {
    router_shared(Arc::new(hub))
}

/// Like [`router`], for a hub that is already shared in an `Arc`.
pub fn router_shared(hub: Arc<Hub>) -> Router {
    hub.set_shared();
    attach(&hub);
    homebase_server::router_shared(hub)
}

/// Options for running Homestead in-process (`homestead serve` / `homestead up`).
#[derive(Debug, Clone)]
pub struct ServeOptions {
    pub db: String,
    pub workspace_dir: Option<PathBuf>,
    pub listen: String,
    pub origin: String,
}

/// Starts Homestead in-process and waits for Ctrl-C.
pub async fn run_server(opts: ServeOptions) -> Result<(), String> {
    if let Some(ws) = &opts.workspace_dir {
        let legacy = homestead_core::app_disk::detect_legacy_locations(ws, Path::new(&opts.db));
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
            }
        }
    }

    let listener = tokio::net::TcpListener::bind(&opts.listen)
        .await
        .map_err(|e| format!("could not listen on {}: {e}", opts.listen))?;
    let running = serve::start_with_apps_dir(
        &opts.db,
        listener,
        &opts.origin,
        opts.workspace_dir,
    )
    .await?;

    println!(
        "Homestead serving {} at http://{}/v1 (origin {})",
        opts.db, running.addr, running.origin
    );
    println!("Workspace: {}", running.workspace_dir.display());
    println!("Apps:      {}", running.apps_dir.display());
    if let Some(lan) = &running.lan_origin {
        println!("Home Wi-Fi: {lan}/");
    }
    match &running.setup_code {
        Some(code) => {
            println!("Not set up yet. Setup code: {code}");
            println!("To set it up, open {}/#setup={code}", running.origin);
        }
        None => println!("Console: {}/", running.origin),
    }
    let _ = std::io::stdout().flush();

    let _ = tokio::signal::ctrl_c().await;
    Ok(())
}

/// Restores a backup folder or `.hsbackup` file into `db` using `HOMESTEAD_RECOVERY_KEY`
/// or an interactive prompt.
pub fn restore_backup(
    db: &str,
    workspace_dir: Option<PathBuf>,
    from_path: &Path,
) -> Result<(), String> {
    if Path::new(db).exists() {
        return Err(format!(
            "{db} already exists; restore into a new database"
        ));
    }
    let key = match std::env::var("HOMESTEAD_RECOVERY_KEY") {
        Ok(k) if !k.trim().is_empty() => k,
        _ => {
            eprint!("Recovery key: ");
            let _ = std::io::stderr().flush();
            let mut line = String::new();
            std::io::stdin()
                .read_line(&mut line)
                .map_err(|e| format!("could not read key: {e}"))?;
            line
        }
    };
    if !from_path.exists() {
        return Err(format!("can't open {}: path not found", from_path.display()));
    }
    let open = match workspace_dir {
        Some(dir) => homestead_core::Store::open_with_apps_dir(db, dir),
        None => homestead_core::Store::open(db),
    };
    match open.and_then(|s| s.restore_backup_from_path(from_path, None, key.trim())) {
        Ok(info) => {
            println!(
                "Restored {} from {} ({} files). Start your Homestead with `homestead up`.",
                info.homestead.as_deref().unwrap_or("your Homestead"),
                info.create_time,
                info.files
            );
            Ok(())
        }
        Err(e) => {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{db}{suffix}"));
            }
            let _ = std::fs::remove_dir_all(format!("{db}.files"));
            Err(format!("restore failed: {e}"))
        }
    }
}

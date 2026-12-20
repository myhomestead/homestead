//! Running Homestead in-process (CLI and desktop app), attaching the Homestead
//! app platform extensions onto `homebase-server`.

pub use homebase_server::serve::Running;

/// Opens the database and serves Homestead on `listener` in the background.
pub async fn start(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
) -> Result<Running, String> {
    start_with_apps_dir(db, listener, origin, None).await
}

/// Like [`start`], with an optional default workspace/apps folder.
pub async fn start_with_apps_dir(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
    default_apps_dir: Option<std::path::PathBuf>,
) -> Result<Running, String> {
    homebase_server::serve::start_with_init(
        db,
        listener,
        origin,
        default_apps_dir,
        homestead_core::Edition::Homestead,
        |hub| {
            crate::attach(hub);
        },
    )
    .await
}

/// Starts a standalone `homebase` AEP backend without Homestead app extensions.
pub async fn start_homebase(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
) -> Result<Running, String> {
    homebase_server::serve::start_homebase(db, listener, origin).await
}

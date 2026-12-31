//! Running a hub on this computer: used by the `homestead-hub` binary and
//! by the desktop app, which runs the hub inside itself.

use std::fmt;
use std::net::SocketAddr;
use std::time::Duration;

use homestead_core::{ids, Store};

use crate::{Config, Hub};

/// Waits for `SIGINT` (Ctrl-C) or, on Unix platforms, `SIGTERM` (sent by Docker,
/// Kubernetes, systemd, and Cloudflare Containers before stopping or sleeping a container).
/// Returns the name of the received signal.
pub async fn shutdown_signal() -> &'static str {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sigterm) => {
                let _ = sigterm.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => "SIGINT",
        _ = terminate => "SIGTERM",
    }
}

/// A hub that is serving.
#[derive(Clone)]
pub struct Running {
    pub addr: SocketAddr,
    /// The Homestead's configured origin (e.g. `http://localhost:<port>` or reverse-proxy URL).
    pub origin: String,
    /// The address on this computer, `http://localhost:<port>`.
    pub local: String,
    /// Set until the first superuser is created.
    pub setup_code: Option<String>,
    /// Signs a superuser in from this computer (`POST /v1/sessions:localSignIn`).
    pub local_key: String,
    /// True when a root static site (`--public-dir` / `site.mount: root`) owns `/`,
    /// placing the Admin Console at `/_/`.
    pub has_public_site: bool,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    done_rx: tokio::sync::watch::Receiver<bool>,
    hub: std::sync::Arc<Hub>,
}

impl fmt::Debug for Running {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Running")
            .field("addr", &self.addr)
            .field("origin", &self.origin)
            .field("local", &self.local)
            .field("setup_code", &self.setup_code)
            .field("local_key", &self.local_key)
            .field("has_public_site", &self.has_public_site)
            .finish()
    }
}

impl Running {
    /// The console address that signs in (or sets up) without a passkey.
    /// Only for this computer: it carries the local key.
    pub fn console_url(&self) -> String {
        let base = if self.has_public_site {
            format!("{}/_/", self.local)
        } else {
            format!("{}/", self.local)
        };
        // Both, so the same link works before and after setup.
        match &self.setup_code {
            Some(code) => format!("{base}#setup={code}&local={}", self.local_key),
            None => format!("{base}#local={}", self.local_key),
        }
    }

    /// Stops accepting new connections, drains in-flight HTTP requests up to `grace`,
    /// and flushes SQLite state cleanly so container/Litestream shutdowns never lose writes.
    pub async fn shutdown(&self, grace: Duration) {
        let _ = self.shutdown_tx.send(true);
        let mut done_rx = self.done_rx.clone();
        let _ = tokio::time::timeout(grace, done_rx.wait_for(|v| *v)).await;
        let hub = std::sync::Arc::clone(&self.hub);
        if let Ok(Err(e)) =
            tokio::task::spawn_blocking(move || hub.store.flush_on_shutdown()).await
        {
            eprintln!("shutdown database flush warning: {e}");
        }
    }
}

/// Opens the database and serves the hub on `listener` in the background.
/// `origin` is the address browsers use, which passkeys are bound to.
pub async fn start(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
) -> Result<Running, String> {
    start_with_apps_dir(db, listener, origin, None).await
}

/// Configuration options for [`start_homestead_with_options`].
#[derive(Default)]
pub struct ServeOptions {
    pub public_site: Option<crate::StaticSiteConfig>,
    pub db_backend: Option<std::sync::Arc<dyn homestead_core::DbBackend>>,
    pub blob_backend: Option<std::sync::Arc<dyn homestead_core::BlobBackend>>,
    pub cors_origins: Vec<String>,
}

/// Starts a standalone `homestead` AEP backend server.
pub async fn start_homestead(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
) -> Result<Running, String> {
    start_with_options(db, listener, origin, None, ServeOptions::default(), None).await
}

/// Starts a standalone `homestead` server with an optional root static site (`--public-dir`).
pub async fn start_homestead_with_site(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
    public_site: Option<crate::StaticSiteConfig>,
) -> Result<Running, String> {
    start_with_options(
        db,
        listener,
        origin,
        None,
        ServeOptions {
            public_site,
            ..Default::default()
        },
        None,
    )
    .await
}

/// Starts a standalone `homestead` server with an optional root static site and custom [`homestead_core::BlobBackend`].
pub async fn start_homestead_with_site_and_blobs(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
    public_site: Option<crate::StaticSiteConfig>,
    blob_backend: Option<std::sync::Arc<dyn homestead_core::BlobBackend>>,
) -> Result<Running, String> {
    start_with_options(
        db,
        listener,
        origin,
        None,
        ServeOptions {
            public_site,
            blob_backend,
            ..Default::default()
        },
        None,
    )
    .await
}

/// Starts a standalone `homestead` server with full [`ServeOptions`] (static site, blob backend, CORS origins).
pub async fn start_homestead_with_options(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
    options: ServeOptions,
) -> Result<Running, String> {
    start_with_options(db, listener, origin, None, options, None).await
}

/// Like [`start`], with an optional default workspace folder.
pub async fn start_with_apps_dir(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
    default_apps_dir: Option<std::path::PathBuf>,
) -> Result<Running, String> {
    start_with_options(
        db,
        listener,
        origin,
        default_apps_dir,
        ServeOptions::default(),
        None,
    )
    .await
}

/// Starts a server with a custom hook invoked on the constructed `Arc<Hub>`
/// immediately before building the router and configuring the Front Door runtime.
pub async fn start_with_init(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
    default_apps_dir: Option<std::path::PathBuf>,
    on_hub_init: impl FnOnce(&std::sync::Arc<Hub>) + Send + 'static,
) -> Result<Running, String> {
    start_with_options(
        db,
        listener,
        origin,
        default_apps_dir,
        ServeOptions::default(),
        Some(Box::new(on_hub_init)),
    )
    .await
}

type HubInitHook = Box<dyn FnOnce(&std::sync::Arc<Hub>) + Send>;

async fn start_with_options(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
    _default_apps_dir: Option<std::path::PathBuf>,
    options: ServeOptions,
    on_hub_init: Option<HubInitHook>,
) -> Result<Running, String> {
    let store = match options.db_backend {
        Some(db_backend) => {
            let blob_dir = std::path::PathBuf::from(format!("{db}.files"));
            let blob_backend = match options.blob_backend {
                Some(b) => b,
                None => std::sync::Arc::new(
                    homestead_core::LocalFsBlobBackend::new(blob_dir.clone())
                        .map_err(|e| format!("could not initialize blob dir: {e}"))?,
                ),
            };
            let ai_secret_path = db_backend.local_sqlite_path().map(|p| {
                let mut s = p.as_os_str().to_owned();
                s.push(".ai-secrets");
                std::path::PathBuf::from(s)
            });
            Store::open_with_db_and_blobs(db_backend, blob_dir, blob_backend, ai_secret_path)
        }
        None => match options.blob_backend {
            Some(backend) => Store::open_with_blob_backend(db, backend),
            None => Store::open(db),
        },
    }
    .map_err(|e| format!("could not open {db}: {e}"))?;
    let needs_setup = store.needs_setup().unwrap_or(true);
    let local_key = crate::local_key_for(db)
        .map_err(|e| format!("could not write the local sign-in key: {e}"))?;
    let setup_code = needs_setup.then(|| ids::random(12));
    let origin = origin.to_string();
    let hub = Hub::new(
        store,
        Config {
            origin: origin.clone(),
            setup_code: setup_code.clone(),
            sandbox: None,
            local_key: Some(local_key.clone()),
        },
    )
    .map_err(|e| e.to_string())?;
    if !options.cors_origins.is_empty() {
        hub.set_cors_origins(options.cors_origins)?;
    }
    let has_public_site = options.public_site.is_some();
    if let Some(site) = options.public_site {
        hub.set_public_site(Some(site));
    }
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let local = format!("http://localhost:{}", addr.port());
    hub.set_local_origin(&local);
    let hub = std::sync::Arc::new(hub);
    hub.set_shared();
    if let Some(init) = on_hub_init {
        init(&hub);
    }
    let router = crate::router_shared(hub.clone());
    let app = router.into_make_service_with_connect_info::<SocketAddr>();
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let (done_tx, done_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let shutdown_fut = async move {
            let _ = shutdown_rx.wait_for(|v| *v).await;
        };
        if let Err(e) = axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_fut)
            .await
        {
            eprintln!("server error: {e}");
        }
        let _ = done_tx.send(true);
    });
    Ok(Running {
        addr,
        local,
        origin,
        setup_code,
        local_key,
        has_public_site,
        shutdown_tx,
        done_rx,
        hub,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn starts_and_serves_with_a_link_that_signs_in_locally() {
        let dir = std::env::temp_dir().join(format!("hs-serve-{}", homestead_core::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("home.db").to_string_lossy().into_owned();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let running = super::start(&db, listener, "http://localhost:8787")
            .await
            .unwrap();
        let code = running.setup_code.clone().unwrap();
        assert_eq!(
            running.console_url(),
            format!(
                "http://localhost:{}/#setup={code}&local={}",
                running.addr.port(),
                running.local_key
            )
        );

        let key = r#"{"key":"wrong"}"#;
        let mut s = tokio::net::TcpStream::connect(running.addr).await.unwrap();
        let req = format!(
            "POST /v1/sessions:localSignIn HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{key}",
            key.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        // Loopback was recognized, so it got as far as checking the key.
        assert!(out.starts_with("HTTP/1.1 403"), "{out}");
        assert!(out.contains("key isn't right"), "{out}");

        // Graceful shutdown stops the listener and flushes SQLite cleanly.
        running.shutdown(Duration::from_secs(2)).await;
        assert!(
            tokio::net::TcpStream::connect(running.addr).await.is_err(),
            "listener should be closed after graceful shutdown"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

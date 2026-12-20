//! Running a hub on this computer: used by the `homestead-hub` binary and
//! by the desktop app, which runs the hub inside itself.

use std::net::SocketAddr;

use homestead_core::{ids, Store};

use crate::{Config, Hub};

/// A hub that is serving.
#[derive(Debug, Clone)]
pub struct Running {
    pub addr: SocketAddr,
    /// The Homestead's address: through the front door when it's on.
    pub origin: String,
    /// The address on this computer, `http://localhost:<port>`.
    pub local: String,
    /// Home Wi-Fi `.local` address, when listening on the local network.
    pub lan_origin: Option<String>,
    /// Set until the first superuser is created.
    pub setup_code: Option<String>,
    /// Signs a superuser in from this computer (`POST /v1/sessions:localSignIn`).
    pub local_key: String,
}

impl Running {
    /// The console address that signs in (or sets up) without a passkey.
    /// Only for this computer: it carries the local key.
    pub fn console_url(&self) -> String {
        // Both, so the same link works before and after setup.
        match &self.setup_code {
            Some(code) => format!("{}/#setup={code}&local={}", self.local, self.local_key),
            None => format!("{}/#local={}", self.local, self.local_key),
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

/// Starts a standalone `homestead` AEP backend server.
pub async fn start_homestead(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
) -> Result<Running, String> {
    start_with_options(db, listener, origin, None, None).await
}

/// Like [`start`], with an optional default workspace folder.
pub async fn start_with_apps_dir(
    db: &str,
    listener: tokio::net::TcpListener,
    origin: &str,
    default_apps_dir: Option<std::path::PathBuf>,
) -> Result<Running, String> {
    start_with_options(db, listener, origin, default_apps_dir, None).await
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
    on_hub_init: Option<HubInitHook>,
) -> Result<Running, String> {
    let store = Store::open(db).map_err(|e| format!("could not open {db}: {e}"))?;
    let needs_setup = store.needs_setup().unwrap_or(true);
    let local_key = crate::local_key_for(db)
        .map_err(|e| format!("could not write the local sign-in key: {e}"))?;
    let setup_code = needs_setup.then(|| ids::random(12));
    let remote_access = store
        .setting("remote_access")
        .ok()
        .flatten()
        .unwrap_or_else(|| "local".into());
    // With the front door or Tailscale on, the Homestead's address is that origin.
    let front_door = if remote_access == "relay" {
        store
            .setting("front_door")
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<crate::frontdoor::Settings>(&s).ok())
    } else {
        None
    };
    let tailscale_origin = if remote_access == "tailscale" {
        store
            .setting("tailscale_origin")
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let origin = front_door
        .as_ref()
        .map(|s| s.origin())
        .or_else(|| tailscale_origin.clone())
        .unwrap_or_else(|| origin.to_string());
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
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let local = format!("http://localhost:{}", addr.port());
    let hub = std::sync::Arc::new(hub);
    hub.set_shared();
    if let Some(init) = on_hub_init {
        init(&hub);
    }
    if !addr.ip().is_loopback() {
        if let Some(ip) = crate::lan::local_ipv4() {
            hub.set_lan_info(ip, addr.port());
            crate::lan::spawn_mdns_responder(hub.clone(), ip);
        }
    }
    let router = crate::router_shared(hub.clone());
    let cert_dir: std::path::PathBuf = format!("{db}.certs").into();
    hub.configure_front_door_runtime(router.clone(), cert_dir.clone(), local.clone());
    if front_door.is_some() || tailscale_origin.is_some() {
        hub.apply_front_door()?;
    }
    let lan_origin = hub.lan_origin();
    let app = router.into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("server error: {e}");
        }
    });
    Ok(Running {
        addr,
        local,
        lan_origin,
        origin,
        setup_code,
        local_key,
    })
}

#[cfg(test)]
mod tests {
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
        std::fs::remove_dir_all(&dir).ok();
    }
}

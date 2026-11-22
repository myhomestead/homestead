//! `homestead-client`: what a phone, desktop or web app needs to work with
//! a family's Homestead, so its developer only writes the app.
//!
//! - **Connecting:** turn what someone typed or scanned into an address,
//!   start sign-in in the system browser, finish it from the redirect, and
//!   keep the sign-in fresh. Tokens live in the platform's secure storage,
//!   through [`SecureStore`].
//! - **Standing:** [`Homestead::status`] says whether the app is working,
//!   waiting for an admin to allow it, or signed out, and whom it acts for.
//! - **A local copy:** [`Homestead::sync`] keeps the collections the app
//!   asked for in a SQLite file, following the change feed, and
//!   [`Homestead::watch`] does it in the background while the app is open.
//! - **Offline changes:** [`Homestead::create`], [`Homestead::update`] and
//!   [`Homestead::delete`] change the local copy at once and queue the
//!   change. Syncing sends the queue. If someone else changed a record
//!   meanwhile, the app's fields are applied on top of theirs.
//!
//! Calls block on the network, so apps call them off the main thread.
//! Swift and Kotlin get the same API through UniFFI (see `docs/native-library.md`).

mod cache;
mod http;
mod signin;
mod sync;

use std::sync::{Arc, Mutex};

use cache::Cache;

uniffi::setup_scaffolding!();

/// Something went wrong. `detail` is written for people.
#[derive(Debug, Clone, PartialEq, uniffi::Error)]
pub enum HomesteadError {
    /// The network, or the Homestead's front door, is down.
    Unreachable { detail: String },
    /// Not signed in, or the sign-in ended (disconnected, removed, lapsed).
    SignedOut { detail: String },
    /// Connected, but an admin hasn't allowed the app for the family yet.
    WaitingForAdmin { detail: String },
    /// The Homestead said no, or couldn't find it.
    Refused { status: u16, detail: String },
    /// Something the app passed in was wrong.
    Invalid { detail: String },
}

impl std::fmt::Display for HomesteadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HomesteadError::Unreachable { detail }
            | HomesteadError::SignedOut { detail }
            | HomesteadError::WaitingForAdmin { detail }
            | HomesteadError::Refused { detail, .. }
            | HomesteadError::Invalid { detail } => f.write_str(detail),
        }
    }
}

impl std::error::Error for HomesteadError {}

pub type Result<T> = std::result::Result<T, HomesteadError>;

fn invalid(detail: impl Into<String>) -> HomesteadError {
    HomesteadError::Invalid {
        detail: detail.into(),
    }
}

/// Where the app keeps its secrets: the Keychain on Apple platforms, the
/// Keystore-backed preferences on Android. [`FileStore`] is for tests and
/// desktop tools.
#[uniffi::export(with_foreign)]
pub trait SecureStore: Send + Sync {
    fn get(&self, key: String) -> Option<String>;
    fn set(&self, key: String, value: String);
    fn remove(&self, key: String);
}

/// A [`SecureStore`] in a JSON file, readable only by its owner.
#[derive(uniffi::Object)]
pub struct FileStore {
    path: std::path::PathBuf,
    lock: Mutex<()>,
}

#[uniffi::export]
impl FileStore {
    #[uniffi::constructor]
    pub fn new(path: String) -> Arc<Self> {
        Arc::new(FileStore {
            path: path.into(),
            lock: Mutex::new(()),
        })
    }
}

impl FileStore {
    fn read(&self) -> serde_json::Map<String, serde_json::Value> {
        std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn write(&self, map: &serde_json::Map<String, serde_json::Value>) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&self.path, serde_json::to_vec(map).expect("json"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600));
        }
    }
}

impl SecureStore for FileStore {
    fn get(&self, key: String) -> Option<String> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.read()
            .get(&key)
            .and_then(|v| v.as_str())
            .map(str::to_string)
    }

    fn set(&self, key: String, value: String) {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.read();
        map.insert(key, value.into());
        self.write(&map);
    }

    fn remove(&self, key: String) {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.read();
        map.remove(&key);
        self.write(&map);
    }
}

/// Who the app is, as it tells the Homestead.
#[derive(Debug, Clone, uniffi::Record)]
pub struct AppConfig {
    /// The address of the app's published description, such as
    /// `https://chorely.app/homestead.json`. Leave empty while developing:
    /// the app then registers itself, and shows as unverified.
    pub client_id: String,
    /// The app's name, used when it registers itself.
    pub client_name: String,
    /// Where sign-in returns: a Universal Link / App Link like
    /// `https://chorely.app/homestead/callback`, or `app.chorely:/oauth`.
    pub redirect_uri: String,
    /// What the app asks for, such as `["tasks:write", "events:read"]`.
    /// The collections it can read are the ones its local copy keeps.
    pub scopes: Vec<String>,
    /// A folder for the local copy.
    pub data_dir: String,
}

/// Where the app stands with the Homestead.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum Status {
    /// Not connected: show "Connect your Homestead".
    SignedOut,
    /// Working, acting for `person`, with what the family allowed.
    Connected {
        homestead: String,
        person: String,
        scopes: Vec<String>,
    },
    /// Connected, but an admin hasn't allowed the app (or what it asked for)
    /// yet. It starts working by itself once they do.
    WaitingForAdmin { homestead: String, person: String },
    /// An admin said no.
    Declined { homestead: String, person: String },
    /// Signed in, but the Homestead can't be reached right now. The local
    /// copy still works, and changes wait.
    Unreachable { homestead: String },
}

/// One record, as JSON with its identity pulled out.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Record {
    pub collection: String,
    pub id: String,
    /// `collection/id`.
    pub path: String,
    /// Changes when the record does. Empty for one made here and not yet
    /// sent.
    pub etag: String,
    /// The whole record, as the API returns it.
    pub json: String,
}

/// What a sync did.
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct SyncReport {
    /// Collections whose local copy changed.
    pub changed: Vec<String>,
    /// Queued changes sent.
    pub sent: u32,
    /// Changes applied on top of someone else's newer version.
    pub merged: u32,
    /// Changes the Homestead refused (and that were dropped), with why.
    pub refused: Vec<String>,
}

/// Told about changes while [`Homestead::watch`] runs, on its thread.
#[uniffi::export(with_foreign)]
pub trait ChangeListener: Send + Sync {
    fn on_sync(&self, report: SyncReport);
    fn on_status(&self, status: Status);
}

/// Stops a [`Homestead::watch`].
#[derive(uniffi::Object)]
pub struct Watcher {
    stop: Arc<std::sync::atomic::AtomicBool>,
}

#[uniffi::export]
impl Watcher {
    pub fn stop(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Turns what someone typed or scanned into a Homestead address:
/// `ellis.example.com` and `https://ellis.example.com/#/` both become
/// `https://ellis.example.com`. Plain `http` is kept only for this computer.
#[uniffi::export]
pub fn homestead_address(input: String) -> Result<String> {
    let s = input.trim();
    if s.is_empty() {
        return Err(invalid("type your Homestead's address, or scan its code"));
    }
    let with_scheme = if s.contains("://") {
        s.to_string()
    } else {
        format!("https://{s}")
    };
    let (scheme, rest) = with_scheme.split_once("://").expect("has scheme");
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_lowercase();
    if host.is_empty() || host.contains(char::is_whitespace) || host.contains('@') {
        return Err(invalid(format!("\"{s}\" isn't an address")));
    }
    let local = host.starts_with("localhost") || host.starts_with("127.0.0.1");
    match scheme.to_lowercase().as_str() {
        "https" => Ok(format!("https://{host}")),
        "http" if local => Ok(format!("http://{host}")),
        "http" => Ok(format!("https://{host}")),
        other => Err(invalid(format!("\"{other}\" addresses aren't supported"))),
    }
}

/// The collections an app's scopes let it read: what its local copy keeps.
pub(crate) fn readable_collections(scopes: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for s in scopes {
        if let Some((coll, level)) = s.split_once(':') {
            if matches!(level, "read" | "extend" | "write")
                && !matches!(coll, "blobs" | "notifications" | "*")
                && !out.iter().any(|c| c == coll)
            {
                out.push(coll.to_string());
            }
        }
    }
    out
}

/// A connection to one Homestead, for one app.
#[derive(uniffi::Object)]
pub struct Homestead {
    config: AppConfig,
    cache: Cache,
    http: http::Http,
    /// One sync (or send) at a time.
    sync_lock: Mutex<()>,
    /// What changes sent straight away did, for the next sync's report.
    carried: Mutex<SyncReport>,
}

#[uniffi::export]
impl Homestead {
    /// Opens (or makes) the local copy. Doesn't touch the network.
    #[uniffi::constructor]
    pub fn new(config: AppConfig, secrets: Arc<dyn SecureStore>) -> Result<Arc<Self>> {
        if config.scopes.is_empty() {
            return Err(invalid("the app needs to ask for at least one permission"));
        }
        let cache = Cache::open(&config.data_dir)?;
        Ok(Arc::new(Homestead {
            http: http::Http::new(secrets),
            config,
            cache,
            sync_lock: Mutex::new(()),
            carried: Mutex::new(SyncReport::default()),
        }))
    }

    /// Step one of connecting: returns the address to open in the system
    /// browser (`ASWebAuthenticationSession`, Custom Tabs).
    pub fn start_sign_in(&self, address: String) -> Result<String> {
        signin::start(self, &address)
    }

    /// Step two: give it the address sign-in returned to (the redirect,
    /// with its `?code=…`). Returns where the app stands.
    pub fn finish_sign_in(&self, callback_url: String) -> Result<Status> {
        signin::finish(self, &callback_url)?;
        Ok(self.status())
    }

    /// Where the app stands. Never fails: trouble shows as a status.
    pub fn status(&self) -> Status {
        signin::status(self)
    }

    /// Signs out: ends the connection on the Homestead (when it can be
    /// reached), forgets the tokens and clears the local copy.
    pub fn sign_out(&self) {
        signin::sign_out(self);
    }

    /// Sends queued changes, then brings the local copy up to date.
    pub fn sync(&self) -> Result<SyncReport> {
        sync::sync(self, 0)
    }

    /// Keeps syncing on a background thread until stopped, waiting on the
    /// Homestead for changes rather than polling.
    pub fn watch(self: Arc<Self>, listener: Arc<dyn ChangeListener>) -> Arc<Watcher> {
        sync::watch(self, listener)
    }

    /// Records in the local copy, oldest first.
    pub fn records(&self, collection: String) -> Result<Vec<Record>> {
        self.cache.list(&collection)
    }

    /// One record from the local copy.
    pub fn record(&self, collection: String, id: String) -> Result<Option<Record>> {
        self.cache.get(&collection, &id)
    }

    /// Makes a record, here at once and on the Homestead at the next sync.
    /// `json` is the record's fields; `id` is chosen here if empty.
    pub fn create(&self, collection: String, json: String) -> Result<Record> {
        sync::create(self, &collection, &json)
    }

    /// Changes a record with a JSON merge patch (`{"done": true}`).
    pub fn update(&self, collection: String, id: String, patch: String) -> Result<Record> {
        sync::update(self, &collection, &id, &patch)
    }

    pub fn delete(&self, collection: String, id: String) -> Result<()> {
        sync::delete(self, &collection, &id)
    }

    /// Changes made here that the Homestead hasn't got yet.
    pub fn pending_changes(&self) -> Result<u32> {
        self.cache.outbox_len()
    }

    /// A direct API call, for anything else (`GET`, `v1/types`). Returns
    /// the JSON body.
    pub fn call(&self, method: String, path: String, body: Option<String>) -> Result<String> {
        let body = body
            .map(|b| serde_json::from_str(&b).map_err(|e| invalid(format!("body isn't JSON: {e}"))))
            .transpose()?;
        let v = self.http.call(&method, &path, body.as_ref(), &[])?;
        Ok(v.to_string())
    }
}

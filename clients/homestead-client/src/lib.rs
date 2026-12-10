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
pub mod discovery;
mod http;
mod media;
mod signin;
mod sync;

use std::sync::{Arc, Mutex};

use cache::Cache;
pub use discovery::{discover_local_homesteads, parse_mdns_response, DiscoveredHomestead};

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
    /// `https://chorely.app/homestead.json`. Leave empty to register directly
    /// with the Homestead during sign-in (no website required).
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
    /// The app's schema version (e.g. `1`, or `0` if the app declares no schema).
    pub schema_version: u32,
    /// JSON array of collection specs declared by the app (`"[]"` or `""` if none).
    pub collections_json: String,
    /// Optional JSON object declaring the app's `AccessPolicy` (`""` if none).
    #[uniffi(default = "")]
    pub access_policy_json: String,
    /// Optional JSON object declaring native deep-link metadata (`ios_app_id`,
    /// `android_package`, `android_sha256_cert_fingerprints`, `url_scheme`,
    /// `ios_store_url`, `android_store_url`; `""` if none).
    #[uniffi(default = "")]
    pub native_links_json: String,
}

/// Components parsed from a Homestead invite link (Universal Link `/i/{id}#...`,
/// per-app Universal Link `/apps/{app_id}/i/{id}#...`, or custom-scheme handoff
/// `<scheme>:/invite?url=...`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ParsedInviteLink {
    pub homestead: String,
    pub invite_id: String,
    pub app_id: Option<String>,
    pub secret: String,
}

/// Result of syncing the app's declared schema with the Homestead.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SchemaSyncResult {
    /// `"unchanged"`, `"applied"`, or `"pending_approval"`.
    pub status: String,
    /// Proposal path (e.g. `"proposals/pr123"`) when `status == "pending_approval"`.
    pub proposal: Option<String>,
}

/// Metadata for a stored file (blob).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BlobInfo {
    /// `blobs/{id}`.
    pub path: String,
    pub id: String,
    pub content_type: String,
    pub size: u64,
    pub sha256: String,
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

/// Which logical AI capability tiers are usable for this app right now.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AiTiers {
    pub fast: bool,
    pub smart: bool,
    pub vision: bool,
}

/// Live AI capabilities for this app on the connected Homestead.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AiCapabilities {
    pub available: bool,
    pub tiers: AiTiers,
    pub local_only: bool,
    pub remaining_today: u32,
}

/// Token counts reported by an AI generation call.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AiUsage {
    pub input_tokens: u32,
    pub output_tokens: u32,
}

/// Request payload for `ai_generate`, `ai_extract`, and `ai_generate_stream`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AiGenerateRequest {
    pub prompt: String,
    pub system: Option<String>,
    pub tier: Option<String>,
    pub schema_json: Option<String>,
    pub blobs: Vec<String>,
    pub max_tokens: Option<u32>,
}

/// Response payload from `ai_generate`, `ai_extract`, and `ai_generate_stream`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AiGenerateResponse {
    pub text: Option<String>,
    pub data_json: Option<String>,
    pub tier: String,
    pub provider_kind: String,
    pub usage: AiUsage,
}

/// Incremental text delta delivered during `ai_generate_stream`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AiStreamChunk {
    pub text: String,
}

/// Receives live incremental text chunks during [`Homestead::ai_generate_stream`].
#[uniffi::export(callback_interface)]
pub trait AiStreamCallback: Send + Sync {
    fn on_delta(&self, chunk: AiStreamChunk);
}

/// Receives streaming transfer progress during [`Homestead::upload_blob_file`]
/// and [`Homestead::download_blob_to_file`].
#[uniffi::export(callback_interface)]
pub trait TransferProgress: Send + Sync {
    fn on_progress(&self, transferred_bytes: u64, total_bytes: Option<u64>);
}

/// Metadata for a blob downloaded to disk via [`Homestead::download_blob_to_file`].
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DownloadedBlob {
    pub file_path: String,
    pub content_type: String,
    pub variant: String,
    pub size_bytes: u64,
    pub etag: String,
}

/// A locally cached blob (or derived variant) stored under `data_dir/media/`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CachedBlob {
    /// Canonical blob path (`"blobs/{id}"`) or `"pending://{upload_id}"` for queued uploads.
    pub blob_path: String,
    /// Absolute path to the cached file on disk.
    pub file_path: String,
    pub content_type: String,
    /// Actual variant stored (`"thumb"`, `"view"`, `"poster"`, `"stream"`, or `"original"`).
    pub variant: String,
    pub size_bytes: u64,
    pub etag: String,
    /// `true` when returned directly from disk (or validated via `304 Not Modified`).
    pub from_cache: bool,
}

/// Current usage and configured LRU cap of the local media disk cache.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MediaCacheStats {
    pub entry_count: u32,
    pub total_bytes: u64,
    /// Maximum cache size in bytes (`0` = unlimited).
    pub max_bytes: u64,
}

/// Summary of what a media-cache prune removed.
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct MediaPruneReport {
    /// Entries removed because the blob is no longer referenced by any visible
    /// record or blob access was revoked.
    pub removed_unreferenced: u32,
    /// Cached `"original"` entries removed because the caller lost the
    /// `original_capability` (for example `save_photo` changed to `false`).
    pub removed_downgraded: u32,
    /// Entries evicted by the LRU size budget.
    pub removed_lru: u32,
    /// Total bytes freed on disk.
    pub bytes_freed: u64,
}

/// A durable queued media upload waiting to be sent (optionally paired with
/// atomic record creation).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct QueuedUpload {
    pub id: String,
    /// Durable copy of the file staged under `data_dir/uploads/`.
    pub staged_file_path: String,
    pub content_type: String,
    pub size_bytes: u64,
    /// `"pending"`, `"uploading"`, `"uploaded"` (blob stored, record pending), or `"failed"`.
    pub state: String,
    /// Populated (`"blobs/{id}"`) once the blob upload succeeds, before the linked record commits.
    pub uploaded_blob_path: Option<String>,
    /// Target collection if this upload creates a record (e.g. `"photos"`).
    pub record_collection: Option<String>,
    /// Pre-assigned record ID when `record_collection` is set.
    pub record_id: Option<String>,
    /// Record field that receives the uploaded `"blobs/{id}"` path (e.g. `"blob"`).
    pub record_field: Option<String>,
    pub attempts: u32,
    pub last_error: Option<String>,
}

/// One queued upload that completed during [`Homestead::flush_uploads`].
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CompletedUpload {
    pub upload_id: String,
    pub blob: BlobInfo,
    pub record: Option<Record>,
}

/// Result of flushing the durable offline upload queue.
#[derive(Debug, Clone, Default, PartialEq, uniffi::Record)]
pub struct UploadQueueReport {
    pub completed: Vec<CompletedUpload>,
    pub failed: Vec<String>,
    pub remaining: u32,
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

fn split_host_only(host_port: &str, original: &str) -> Result<String> {
    if let Some(rest) = host_port.strip_prefix('[') {
        let Some((ipv6, after)) = rest.split_once(']') else {
            return Err(invalid(format!("\"{original}\" isn't an address")));
        };
        if ipv6.is_empty() {
            return Err(invalid(format!("\"{original}\" isn't an address")));
        }
        if !after.is_empty() {
            let Some(port) = after.strip_prefix(':') else {
                return Err(invalid(format!("\"{original}\" isn't an address")));
            };
            if port.is_empty() || port.parse::<u16>().is_err() {
                return Err(invalid(format!("\"{original}\" isn't an address")));
            }
        }
        return Ok(ipv6.to_string());
    }
    if let Some((host, port)) = host_port.rsplit_once(':') {
        if host.is_empty() || port.is_empty() || port.parse::<u16>().is_err() {
            return Err(invalid(format!("\"{original}\" isn't an address")));
        }
        Ok(host.to_string())
    } else {
        Ok(host_port.to_string())
    }
}

fn is_local_host(host_only: &str) -> bool {
    if matches!(host_only, "localhost" | "127.0.0.1" | "::1") {
        return true;
    }
    if let Ok(ip) = host_only.parse::<std::net::Ipv4Addr>() {
        if ip.is_private() || ip.is_loopback() || ip.is_link_local() {
            return true;
        }
    }
    if let Some(prefix) = host_only.strip_suffix(".local") {
        return !prefix.is_empty()
            && !prefix.starts_with('.')
            && !prefix.ends_with('.')
            && prefix.split('.').all(|label| {
                !label.is_empty()
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
    }
    false
}

/// Turns what someone typed or scanned into a Homestead address:
/// `ellis.example.com` and `https://ellis.example.com/#/` both become
/// `https://ellis.example.com`. Plain `http` is kept for Home Wi-Fi `.local`
/// addresses as well as `localhost` and `127.0.0.1`.
#[uniffi::export]
pub fn homestead_address(input: String) -> Result<String> {
    let s = input.trim();
    if s.is_empty() {
        return Err(invalid("type your Homestead's address, or scan its code"));
    }
    let (scheme, rest) = match s.split_once("://") {
        Some((sc, r)) => (sc.to_lowercase(), r),
        None => (String::new(), s),
    };
    let host_port = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_lowercase();
    if host_port.is_empty() || host_port.contains(char::is_whitespace) || host_port.contains('@') {
        return Err(invalid(format!("\"{s}\" isn't an address")));
    }
    let host_only = split_host_only(&host_port, s)?;
    if host_only.starts_with('.') || host_only.ends_with('.') {
        return Err(invalid(format!("\"{s}\" isn't an address")));
    }
    let local = is_local_host(&host_only);
    match scheme.as_str() {
        "" if local => Ok(format!("http://{host_port}")),
        "" => Ok(format!("https://{host_port}")),
        "https" => Ok(format!("https://{host_port}")),
        "http" if local => Ok(format!("http://{host_port}")),
        "http" => Ok(format!("https://{host_port}")),
        other => Err(invalid(format!("\"{other}\" addresses aren't supported"))),
    }
}

/// Parses a Homestead invite link (Universal Link `/i/{id}#{secret}`, per-app
/// Universal Link `/apps/{app_id}/i/{id}#{secret}`, or custom-scheme handoff
/// `<scheme>:/invite?url=...`).
#[uniffi::export]
pub fn parse_invite_link(invite_url: String) -> Result<ParsedInviteLink> {
    signin::parse_invite_link(&invite_url)
}

/// Parses and validates `AppConfig::collections_json`.
pub(crate) fn parse_collections(collections_json: &str) -> Result<Vec<serde_json::Value>> {
    let trimmed = collections_json.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let parsed: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|e| invalid(format!("collections_json isn't valid JSON: {e}")))?;
    let serde_json::Value::Array(items) = parsed else {
        return Err(invalid("collections_json must be a JSON array"));
    };
    if !items.iter().all(|v| v.is_object()) {
        return Err(invalid(
            "each collection in collections_json must be a JSON object",
        ));
    }
    Ok(items)
}

/// Parses and validates optional `AppConfig::access_policy_json`.
pub(crate) fn parse_access_policy(access_policy_json: &str) -> Result<Option<serde_json::Value>> {
    let trimmed = access_policy_json.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|e| invalid(format!("access_policy_json isn't valid JSON: {e}")))?;
    if !parsed.is_object() {
        return Err(invalid("access_policy_json must be a JSON object"));
    }
    Ok(Some(parsed))
}

/// Parses and validates optional `AppConfig::native_links_json`.
pub(crate) fn parse_native_links(native_links_json: &str) -> Result<Option<serde_json::Value>> {
    let trimmed = native_links_json.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let parsed: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|e| invalid(format!("native_links_json isn't valid JSON: {e}")))?;
    if !parsed.is_object() {
        return Err(invalid("native_links_json must be a JSON object"));
    }
    Ok(Some(parsed))
}

fn canonicalize_json(v: &serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Object(map) => {
            let mut sorted = serde_json::Map::new();
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for k in keys {
                sorted.insert(k.clone(), canonicalize_json(&map[k]));
            }
            serde_json::Value::Object(sorted)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(canonicalize_json).collect())
        }
        other => other.clone(),
    }
}

fn schema_hash(
    schema_version: u32,
    collections: &[serde_json::Value],
    access: Option<&serde_json::Value>,
) -> String {
    use sha2::Digest;
    let canonical = canonicalize_json(&serde_json::Value::Array(collections.to_vec()));
    let mut hasher = sha2::Sha256::new();
    hasher.update(schema_version.to_string().as_bytes());
    hasher.update(b":");
    hasher.update(canonical.to_string().as_bytes());
    if let Some(acc) = access {
        hasher.update(b":");
        hasher.update(canonicalize_json(acc).to_string().as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn validate_blob_path(path: &str) -> Result<String> {
    let trimmed = path.trim().trim_start_matches('/');
    let Some(id) = trimmed.strip_prefix("blobs/") else {
        return Err(invalid("blob path must look like \"blobs/{id}\""));
    };
    if id.is_empty()
        || id.contains('/')
        || id.contains('\\')
        || id.contains("..")
        || id.contains('?')
        || id.contains('#')
        || id.contains(':')
        || id.contains(char::is_whitespace)
    {
        return Err(invalid(format!("invalid blob path \"{path}\"")));
    }
    Ok(format!("blobs/{id}"))
}

/// The collections an app's scopes let it read: what its local copy keeps.
pub(crate) fn readable_collections(scopes: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for s in scopes {
        if let Some((coll, level)) = s.split_once(':') {
            if matches!(level, "read" | "extend" | "write")
                && !matches!(
                    coll,
                    "blobs"
                        | "*"
                        | "groups"
                        | "grants"
                        | "invites"
                        | "ai"
                        | "schema"
                        | "sandboxes"
                        | "proposals"
                )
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

impl Homestead {
    pub(crate) fn has_declared_schema(&self) -> bool {
        if self.config.schema_version > 0 {
            return true;
        }
        if parse_collections(&self.config.collections_json)
            .map(|c| !c.is_empty())
            .unwrap_or(false)
        {
            return true;
        }
        parse_access_policy(&self.config.access_policy_json)
            .ok()
            .flatten()
            .is_some()
    }

    pub(crate) fn is_acting_for_guest(&self) -> bool {
        self.cache
            .meta("acting_for_role")
            .ok()
            .flatten()
            .as_deref()
            == Some("guest")
    }

    /// Resolves and caches this connected app's `app_id` from
    /// `GET /v1/sessions/current` (`principal: "apps/{app_id}"`).
    fn app_id(&self) -> Result<String> {
        let session = self
            .http
            .session()
            .ok_or_else(|| http::signed_out("not signed in"))?;
        if self.cache.meta("app_id_hub")?.as_deref() == Some(session.hub.as_str()) {
            if let Some(id) = self.cache.meta("app_id")? {
                if !id.is_empty() {
                    return Ok(id);
                }
            }
        }
        let v = self.http.call("GET", "v1/sessions/current", None, &[])?;
        let app_id = v["principal"]
            .as_str()
            .and_then(|p| p.strip_prefix("apps/"))
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid("this sign-in isn't an app connection"))?
            .to_string();
        if let Some(role) = v["acting_for_role"].as_str() {
            let _ = self.cache.set_meta("acting_for_role", role);
        }
        self.cache.set_meta("app_id", &app_id)?;
        self.cache.set_meta("app_id_hub", &session.hub)?;
        Ok(app_id)
    }
}

#[uniffi::export]
impl Homestead {
    /// Opens (or makes) the local copy. Doesn't touch the network.
    #[uniffi::constructor]
    pub fn new(config: AppConfig, secrets: Arc<dyn SecureStore>) -> Result<Arc<Self>> {
        if config.scopes.is_empty() {
            return Err(invalid("the app needs to ask for at least one permission"));
        }
        parse_collections(&config.collections_json)?;
        parse_access_policy(&config.access_policy_json)?;
        parse_native_links(&config.native_links_json)?;
        let cache = Cache::open(&config.data_dir)?;
        let schema_version = config.schema_version;
        Ok(Arc::new(Homestead {
            http: http::Http::new(secrets, schema_version),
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

    /// Connects directly from an app-scoped invite link
    /// (`https://your-homestead/i/{id}#{secret}`) without a browser sign-in.
    pub fn claim_app_invite(
        &self,
        invite_url: String,
        device_name: Option<String>,
    ) -> Result<Status> {
        signin::claim_app_invite(self, &invite_url, device_name.as_deref())?;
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

    /// Fetches and caches effective permissions (`GET /v1/permissions`) and
    /// immediately prunes any cached original media that is no longer permitted.
    pub fn refresh_permissions(&self) -> Result<String> {
        let v = self.http.call("GET", "v1/permissions", None, &[])?;
        let raw = v.to_string();
        self.cache.set_meta("permissions_json", &raw)?;
        let _ = media::prune_media_cache(self, &std::collections::HashSet::new(), false);
        Ok(raw)
    }

    /// Returns cached effective permissions JSON, fetching once if not cached.
    pub fn permissions(&self) -> Result<String> {
        if let Some(raw) = self.cache.meta("permissions_json")? {
            if !raw.is_empty() {
                return Ok(raw);
            }
        }
        self.refresh_permissions()
    }

    /// Checks whether the signed-in person holds `verb` on `collection`
    /// (optionally scoped to a specific container `target`, e.g. `"albums/al1"`).
    pub fn can(
        &self,
        target: Option<String>,
        collection: String,
        verb: String,
    ) -> Result<bool> {
        let raw = self.permissions()?;
        let v: serde_json::Value =
            serde_json::from_str(&raw).map_err(|e| invalid(e.to_string()))?;
        let verb_matches = |arr: Option<&Vec<serde_json::Value>>| -> bool {
            let Some(items) = arr else { return false };
            items.iter().filter_map(|x| x.as_str()).any(|have| {
                have == verb
                    || (verb == "update_own" && have == "update")
                    || (verb == "delete_own" && have == "delete")
            })
        };
        if let Some(t) = target.as_deref().filter(|s| !s.is_empty()) {
            if let Some(tverbs) = v["targets"][t]["verbs"].as_object() {
                if verb_matches(tverbs.get(&collection).and_then(|x| x.as_array()))
                    || verb_matches(tverbs.get("*").and_then(|x| x.as_array()))
                {
                    return Ok(true);
                }
            }
        }
        Ok(verb_matches(
            v["collections"][&collection]["verbs"].as_array(),
        ))
    }

    /// Resolves an app-declared capability (e.g. `"save_photo"` or `"screenshot"`)
    /// for the signed-in person, optionally scoped to `target` (`"albums/al1"`).
    /// Fails closed (`false`) if unknown.
    pub fn capability(&self, target: Option<String>, capability: String) -> Result<bool> {
        let raw = self.permissions()?;
        let v: serde_json::Value =
            serde_json::from_str(&raw).map_err(|e| invalid(e.to_string()))?;
        if let Some(t) = target.as_deref().filter(|s| !s.is_empty()) {
            if let Some(b) = v["targets"][t]["capabilities"][&capability].as_bool() {
                return Ok(b);
            }
        }
        Ok(v["app_capabilities"][&capability]
            .as_bool()
            .unwrap_or(false))
    }

    /// Syncs this app's declared schema (`AppConfig.schema_version`,
    /// `collections_json`, and `access_policy_json`) with the Homestead via
    /// `POST /v1/apps/{id}:syncSchema`. Skips the network call if already synced
    /// or when signed in as a guest.
    pub fn sync_schema(&self) -> Result<SchemaSyncResult> {
        let collections = parse_collections(&self.config.collections_json)?;
        let access = parse_access_policy(&self.config.access_policy_json)?;
        if self.config.schema_version == 0 && collections.is_empty() && access.is_none() {
            return Ok(SchemaSyncResult {
                status: "unchanged".into(),
                proposal: None,
            });
        }
        let session = self
            .http
            .session()
            .ok_or_else(|| http::signed_out("not signed in"))?;
        if self.is_acting_for_guest() {
            return Ok(SchemaSyncResult {
                status: "unchanged".into(),
                proposal: None,
            });
        }
        let effective_version = self.config.schema_version.max(1);
        let hash = schema_hash(effective_version, &collections, access.as_ref());
        if self.cache.meta("synced_schema_hub")?.as_deref() == Some(session.hub.as_str())
            && self.cache.meta("synced_schema_hash")?.as_deref() == Some(hash.as_str())
        {
            return Ok(SchemaSyncResult {
                status: "unchanged".into(),
                proposal: None,
            });
        }
        let app_id = self.app_id()?;
        if self.is_acting_for_guest() {
            return Ok(SchemaSyncResult {
                status: "unchanged".into(),
                proposal: None,
            });
        }
        let mut body = serde_json::json!({
            "schema_version": effective_version,
            "collections": collections,
        });
        if let Some(acc) = access {
            body["access"] = acc;
        }
        let res = match self.http.call(
            "POST",
            &format!("v1/apps/{app_id}:syncSchema"),
            Some(&body),
            &[],
        ) {
            Ok(v) => v,
            Err(HomesteadError::Refused {
                status: 403,
                detail,
            }) => {
                if detail.contains("guests can't sync") {
                    let _ = self.cache.set_meta("acting_for_role", "guest");
                    return Ok(SchemaSyncResult {
                        status: "unchanged".into(),
                        proposal: None,
                    });
                }
                return Err(sync::waiting(self).unwrap_or(HomesteadError::Refused {
                    status: 403,
                    detail,
                }));
            }
            Err(e) => return Err(e),
        };
        let status = res["status"].as_str().unwrap_or("unchanged").to_string();
        let proposal = res["proposal"].as_str().map(str::to_string);
        if status == "unchanged" || status == "applied" {
            self.cache.set_meta("synced_schema_hash", &hash)?;
            self.cache.set_meta("synced_schema_hub", &session.hub)?;
        }
        Ok(SchemaSyncResult { status, proposal })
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

    /// Changes made here (queued record edits plus active offline uploads) that
    /// the Homestead hasn't got yet.
    pub fn pending_changes(&self) -> Result<u32> {
        Ok(self.cache.outbox_len()? + self.cache.active_upload_len()?)
    }

    /// Uploads raw bytes as a blob (`POST /v1/blobs`).
    pub fn upload_blob(&self, data: Vec<u8>, content_type: String) -> Result<BlobInfo> {
        if data.is_empty() {
            return Err(invalid("the upload is empty"));
        }
        let ct = validate_content_type(&content_type)?;
        let v = self.http.upload_bytes("v1/blobs", ct, &data)?;
        parse_blob_info(&v, ct, data.len() as u64)
    }

    /// Streams a file directly from disk to `POST /v1/blobs` without buffering
    /// the entire file in memory, reporting progress if a callback is supplied.
    pub fn upload_blob_file(
        &self,
        file_path: String,
        content_type: String,
        progress: Option<Box<dyn TransferProgress>>,
    ) -> Result<BlobInfo> {
        let fp = file_path.trim();
        if fp.is_empty() {
            return Err(invalid("file_path is required"));
        }
        let ct = validate_content_type(&content_type)?;
        let path = std::path::Path::new(fp);
        let fallback_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let v = self
            .http
            .upload_file("v1/blobs", ct, path, progress.as_deref())?;
        parse_blob_info(&v, ct, fallback_size)
    }

    /// Downloads raw bytes for a blob (`GET /v1/{path}:download`).
    pub fn download_blob(&self, path: String) -> Result<Vec<u8>> {
        let p = validate_blob_path(&path)?;
        self.http.download_bytes(&format!("v1/{p}:download"))
    }

    /// Downloads a derived variant (`thumb`, `view`, `poster`, `original`, or
    /// empty for server default) in an optional format (`jpeg`, `webp`, `png`,
    /// or empty) into memory.
    pub fn download_blob_variant(
        &self,
        path: String,
        variant: String,
        format: String,
    ) -> Result<Vec<u8>> {
        let url_path = build_blob_download_path(&path, &variant, &format)?;
        self.http.download_bytes(&url_path)
    }

    /// Streams a blob (or derived variant) directly to `dest_path` on disk
    /// without buffering the entire payload in memory.
    pub fn download_blob_to_file(
        &self,
        path: String,
        dest_path: String,
        variant: String,
        format: String,
        progress: Option<Box<dyn TransferProgress>>,
    ) -> Result<DownloadedBlob> {
        let dp = dest_path.trim();
        if dp.is_empty() {
            return Err(invalid("dest_path is required"));
        }
        let url_path = build_blob_download_path(&path, &variant, &format)?;
        self.http
            .download_to_file(&url_path, std::path::Path::new(dp), progress.as_deref())
    }

    /// Deletes a blob (`DELETE /v1/{path}`) and removes any locally cached copies.
    pub fn delete_blob(&self, path: String) -> Result<()> {
        let p = validate_blob_path(&path)?;
        self.http.call("DELETE", &format!("v1/{p}"), None, &[])?;
        let _ = self.cache.delete_media_for_blob(&p);
        Ok(())
    }

    /// Looks up a locally cached blob (or derived variant) without touching the
    /// network. Also resolves `"pending://{upload_id}"` paths from queued uploads.
    pub fn cached_blob(
        &self,
        path: String,
        variant: String,
        format: String,
    ) -> Result<Option<CachedBlob>> {
        media::cached_blob(self, &path, &variant, &format)
    }

    /// Fetches a blob (or derived variant) into the managed local media cache.
    ///
    /// When `revalidate` is `false`, returns immediately from disk on a cache hit.
    /// When `revalidate` is `true`, sends `If-None-Match` (`304 Not Modified`
    /// keeps the cached file, `200 OK` replaces it, and `403`/`404` purges it).
    pub fn fetch_cached_blob(
        &self,
        path: String,
        variant: String,
        format: String,
        revalidate: bool,
        progress: Option<Box<dyn TransferProgress>>,
    ) -> Result<CachedBlob> {
        media::fetch_cached_blob(
            self,
            &path,
            &variant,
            &format,
            revalidate,
            progress.as_deref(),
        )
    }

    /// Removes all locally cached variants for a single blob (`"blobs/{id}"`).
    pub fn evict_cached_blob(&self, path: String) -> Result<u32> {
        media::evict_cached_blob(self, &path)
    }

    /// Clears the entire managed local media disk cache.
    pub fn clear_media_cache(&self) -> Result<MediaCacheStats> {
        media::clear_media_cache(self)
    }

    /// Returns entry count, disk usage, and LRU byte cap for the media cache.
    pub fn media_cache_stats(&self) -> Result<MediaCacheStats> {
        self.cache.media_cache_stats()
    }

    /// Sets the LRU disk budget for the media cache (`0` = unlimited) and
    /// immediately evicts least-recently-used entries to fit.
    pub fn set_media_cache_max_bytes(&self, max_bytes: u64) -> Result<MediaCacheStats> {
        media::set_media_cache_max_bytes(self, max_bytes)
    }

    /// Prunes cached media that is no longer permitted (revoked/unreferenced
    /// blobs, capability-downgraded `"original"` files, orphan files, and LRU
    /// overflow). Also runs automatically during [`Homestead::sync`].
    pub fn prune_media_cache(&self) -> Result<MediaPruneReport> {
        media::prune_media_cache(self, &std::collections::HashSet::new(), true)
    }

    /// Stages a durable copy of `file_path` in the offline upload queue.
    ///
    /// When `record_collection` and `record_field` are set, an optimistic local
    /// record is written immediately (with `record_field` set to
    /// `"pending://{upload_id}"`, readable via [`Homestead::cached_blob`]) and
    /// committed atomically once the blob finishes uploading during
    /// [`Homestead::flush_uploads`] or [`Homestead::sync`].
    pub fn queue_blob_upload(
        &self,
        file_path: String,
        content_type: String,
        record_collection: Option<String>,
        record_field: Option<String>,
        record_json: Option<String>,
    ) -> Result<QueuedUpload> {
        media::queue_blob_upload(
            self,
            &file_path,
            &content_type,
            record_collection.as_deref(),
            record_field.as_deref(),
            record_json.as_deref(),
        )
    }

    /// Lists all pending, in-progress, and failed items in the durable upload queue.
    pub fn queued_uploads(&self) -> Result<Vec<QueuedUpload>> {
        Ok(self
            .cache
            .list_uploads()?
            .into_iter()
            .map(|r| self.cache.to_queued_upload(r))
            .collect())
    }

    /// Flushes runnable items in the durable upload queue in FIFO order,
    /// streaming each file with optional progress reporting and committing any
    /// linked records atomically.
    pub fn flush_uploads(
        &self,
        progress: Option<Box<dyn TransferProgress>>,
    ) -> Result<UploadQueueReport> {
        media::flush_uploads(self, progress.as_deref())
    }

    /// Resets a failed queued upload so the next [`Homestead::flush_uploads`] or
    /// [`Homestead::sync`] retries it (skipping blob upload if already uploaded).
    pub fn retry_upload(&self, upload_id: String) -> Result<QueuedUpload> {
        media::retry_upload(self, &upload_id)
    }

    /// Cancels a queued upload, deleting its staged local copy and removing any
    /// unsynced optimistic record.
    pub fn cancel_upload(&self, upload_id: String) -> Result<bool> {
        media::cancel_upload(self, &upload_id)
    }

    /// Reads this app's small JSON state (`GET /v1/apps/{app_id}/state`).
    pub fn get_state(&self) -> Result<String> {
        let app_id = self.app_id()?;
        let v = self
            .http
            .call("GET", &format!("v1/apps/{app_id}/state"), None, &[])?;
        Ok(v.to_string())
    }

    /// Applies a JSON merge patch to this app's state
    /// (`PATCH /v1/apps/{app_id}/state`).
    pub fn update_state(&self, patch_json: String) -> Result<String> {
        let patch: serde_json::Value = serde_json::from_str(&patch_json)
            .map_err(|e| invalid(format!("patch_json isn't valid JSON: {e}")))?;
        if !patch.is_object() {
            return Err(invalid("patch_json must be a JSON object"));
        }
        let app_id = self.app_id()?;
        let body = serde_json::json!({ "values": patch });
        let v = self.http.call(
            "PATCH",
            &format!("v1/apps/{app_id}/state"),
            Some(&body),
            &[],
        )?;
        Ok(v.to_string())
    }

    /// Runs one of this app's server handlers (`POST /v1/apps/{app_id}:runHandler`).
    pub fn run_handler(&self, handler: String, input_json: Option<String>) -> Result<String> {
        let handler = handler.trim();
        if handler.is_empty() {
            return Err(invalid("handler name is required"));
        }
        let input = match input_json {
            Some(raw) if !raw.trim().is_empty() => serde_json::from_str::<serde_json::Value>(&raw)
                .map_err(|e| invalid(format!("input_json isn't valid JSON: {e}")))?,
            _ => serde_json::json!({}),
        };
        let app_id = self.app_id()?;
        let body = serde_json::json!({ "handler": handler, "input": input });
        let v = self.http.call(
            "POST",
            &format!("v1/apps/{app_id}:runHandler"),
            Some(&body),
            &[],
        )?;
        Ok(v.to_string())
    }

    /// Checks live AI capabilities for this app (`GET /v1/ai/capabilities`).
    pub fn ai_capabilities(&self) -> Result<AiCapabilities> {
        let v = self.http.call("GET", "v1/ai/capabilities", None, &[])?;
        Ok(AiCapabilities {
            available: v["available"].as_bool().unwrap_or(false),
            tiers: AiTiers {
                fast: v["tiers"]["fast"].as_bool().unwrap_or(false),
                smart: v["tiers"]["smart"].as_bool().unwrap_or(false),
                vision: v["tiers"]["vision"].as_bool().unwrap_or(false),
            },
            local_only: v["local_only"].as_bool().unwrap_or(false),
            remaining_today: v["remaining_today"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0),
        })
    }

    /// Runs a non-streaming AI generation call (`POST /v1/ai:generate`).
    pub fn ai_generate(&self, req: AiGenerateRequest) -> Result<AiGenerateResponse> {
        let body = build_ai_request_body(&req, false)?;
        let v = self
            .http
            .call_with("POST", "v1/ai:generate", Some(&body), &[], true)?;
        parse_ai_response(&v)
    }

    /// Runs structured JSON extraction (`POST /v1/ai:generate` with required `schema_json`).
    pub fn ai_extract(&self, mut req: AiGenerateRequest) -> Result<AiGenerateResponse> {
        let has_schema = req
            .schema_json
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if !has_schema {
            return Err(invalid("ai_extract requires schema_json"));
        }
        if req.prompt.trim().is_empty() && !req.blobs.is_empty() {
            req.prompt = "Extract the requested structured data according to the schema.".into();
        }
        self.ai_generate(req)
    }

    /// Runs a streaming AI generation call (`POST /v1/ai:generate` with `stream: true`),
    /// invoking `callback.on_delta` for each incremental chunk and returning the final payload.
    pub fn ai_generate_stream(
        &self,
        req: AiGenerateRequest,
        callback: Box<dyn AiStreamCallback>,
    ) -> Result<AiGenerateResponse> {
        let body = build_ai_request_body(&req, true)?;
        let mut final_resp: Option<AiGenerateResponse> = None;
        self.http
            .post_sse_long("v1/ai:generate", &body, &mut |event, data| match event {
                "delta" => {
                    let v: serde_json::Value = serde_json::from_str(data)
                        .map_err(|e| invalid(format!("malformed AI delta event: {e}")))?;
                    if let Some(text) = v["text"].as_str() {
                        callback.on_delta(AiStreamChunk {
                            text: text.to_string(),
                        });
                    }
                    Ok(())
                }
                "done" => {
                    let v: serde_json::Value = serde_json::from_str(data)
                        .map_err(|e| invalid(format!("malformed AI done event: {e}")))?;
                    final_resp = Some(parse_ai_response(&v)?);
                    Ok(())
                }
                "error" => {
                    let v: serde_json::Value =
                        serde_json::from_str(data).unwrap_or(serde_json::Value::Null);
                    let detail = v["message"]
                        .as_str()
                        .or_else(|| v["code"].as_str())
                        .unwrap_or("AI stream error")
                        .to_string();
                    Err(HomesteadError::Refused {
                        status: 502,
                        detail,
                    })
                }
                _ => Ok(()),
            })?;
        final_resp.ok_or_else(|| HomesteadError::Refused {
            status: 502,
            detail: "AI stream ended before completing".into(),
        })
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

fn build_ai_request_body(req: &AiGenerateRequest, stream: bool) -> Result<serde_json::Value> {
    if req.prompt.trim().is_empty() && req.blobs.is_empty() {
        return Err(invalid("prompt or blobs must be provided"));
    }
    let mut map = serde_json::Map::new();
    map.insert("prompt".into(), req.prompt.clone().into());
    map.insert("stream".into(), stream.into());
    if let Some(sys) = &req.system {
        if !sys.trim().is_empty() {
            map.insert("system".into(), sys.clone().into());
        }
    }
    if let Some(tier) = &req.tier {
        if !tier.trim().is_empty() {
            map.insert("tier".into(), tier.clone().into());
        }
    }
    if let Some(schema_raw) = &req.schema_json {
        if !schema_raw.trim().is_empty() {
            let schema_val: serde_json::Value = serde_json::from_str(schema_raw)
                .map_err(|e| invalid(format!("schema_json isn't valid JSON: {e}")))?;
            if !schema_val.is_object() {
                return Err(invalid("schema_json must be a JSON object"));
            }
            map.insert("schema".into(), schema_val);
        }
    }
    if !req.blobs.is_empty() {
        map.insert("blobs".into(), serde_json::json!(req.blobs));
    }
    if let Some(max_tokens) = req.max_tokens {
        map.insert("max_tokens".into(), max_tokens.into());
    }
    Ok(serde_json::Value::Object(map))
}

fn parse_ai_response(v: &serde_json::Value) -> Result<AiGenerateResponse> {
    let text = v["text"].as_str().map(str::to_string);
    let data_json = v
        .get("data")
        .filter(|d| !d.is_null())
        .map(|d| d.to_string());
    let tier = v["tier"].as_str().unwrap_or("fast").to_string();
    let provider_kind = v["provider_kind"].as_str().unwrap_or("local").to_string();
    let usage = AiUsage {
        input_tokens: v["usage"]["input_tokens"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        output_tokens: v["usage"]["output_tokens"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
    };
    Ok(AiGenerateResponse {
        text,
        data_json,
        tier,
        provider_kind,
        usage,
    })
}

pub(crate) fn validate_content_type(raw: &str) -> Result<&str> {
    let ct = raw.trim();
    if ct.is_empty() || ct.contains('\r') || ct.contains('\n') {
        return Err(invalid("content_type is required"));
    }
    Ok(ct)
}

pub(crate) fn parse_blob_info(v: &serde_json::Value, fallback_ct: &str, fallback_size: u64) -> Result<BlobInfo> {
    let path = v["path"]
        .as_str()
        .ok_or_else(|| invalid("blob upload came back without a path"))?
        .to_string();
    let id = v["id"]
        .as_str()
        .ok_or_else(|| invalid("blob upload came back without an id"))?
        .to_string();
    let content_type = v["content_type"]
        .as_str()
        .unwrap_or(fallback_ct)
        .to_string();
    let size = v["size_bytes"]
        .as_u64()
        .or_else(|| v["size"].as_u64())
        .unwrap_or(fallback_size);
    let sha256 = v["sha256"].as_str().unwrap_or_default().to_string();
    Ok(BlobInfo {
        path,
        id,
        content_type,
        size,
        sha256,
    })
}

pub(crate) fn build_blob_download_path(path: &str, variant: &str, format: &str) -> Result<String> {
    let p = validate_blob_path(path)?;
    let (nv, nf) = media::normalize_variant_and_format(variant, format)?;
    let mut params: Vec<(&str, &str)> = Vec::new();
    if !nv.is_empty() {
        params.push(("variant", &nv));
    }
    if !nf.is_empty() {
        params.push(("format", &nf));
    }
    if params.is_empty() {
        Ok(format!("v1/{p}:download"))
    } else {
        let qs = params
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        Ok(format!("v1/{p}:download?{qs}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn homestead_address_handles_local_wifi_and_blocks_spoofing() {
        assert_eq!(
            homestead_address("http://ellis-homestead.local:8787/".into()).unwrap(),
            "http://ellis-homestead.local:8787"
        );
        assert_eq!(
            homestead_address("http://ellis-homestead.local:8787".into()).unwrap(),
            "http://ellis-homestead.local:8787"
        );
        assert_eq!(
            homestead_address("ellis-homestead.local:8787".into()).unwrap(),
            "http://ellis-homestead.local:8787"
        );
        assert_eq!(
            homestead_address("https://ellis-homestead.local:8787/".into()).unwrap(),
            "https://ellis-homestead.local:8787"
        );
        assert_eq!(
            homestead_address("http://localhost:8787/".into()).unwrap(),
            "http://localhost:8787"
        );
        assert_eq!(
            homestead_address("http://127.0.0.1:8787".into()).unwrap(),
            "http://127.0.0.1:8787"
        );
        assert_eq!(
            homestead_address("http://localhost.evil.com".into()).unwrap(),
            "https://localhost.evil.com"
        );
        assert_eq!(
            homestead_address("http://evil.local.attacker.com".into()).unwrap(),
            "https://evil.local.attacker.com"
        );
        assert_eq!(
            homestead_address("https://home.example.com/".into()).unwrap(),
            "https://home.example.com"
        );
        assert_eq!(
            homestead_address("Ellis.Example.com/#/x".into()).unwrap(),
            "https://ellis.example.com"
        );
        assert!(homestead_address("http://.local".into()).is_err());
        assert!(homestead_address("http://..local".into()).is_err());
        assert!(homestead_address("ftp://ellis.local".into()).is_err());
        assert!(homestead_address("".into()).is_err());
    }

    #[test]
    fn collections_json_validation_and_hashing() {
        assert!(parse_collections("").unwrap().is_empty());
        assert!(parse_collections("[]").unwrap().is_empty());
        assert!(parse_collections("not json").is_err());
        assert!(parse_collections("{}").is_err());
        assert!(parse_collections("[123]").is_err());

        let a = parse_collections(r#"[{"name":"grocery_items","fields":[{"name":"item","kind":"string"}]}]"#).unwrap();
        let b = parse_collections(r#"[{"fields":[{"kind":"string","name":"item"}],"name":"grocery_items"}]"#).unwrap();
        assert_eq!(schema_hash(1, &a, None), schema_hash(1, &b, None));
        assert_ne!(schema_hash(1, &a, None), schema_hash(2, &a, None));
        let pol = parse_access_policy(r#"{"member_default":"none"}"#).unwrap();
        assert_ne!(schema_hash(1, &a, None), schema_hash(1, &a, pol.as_ref()));
        assert_eq!(
            readable_collections(&[
                "albums:write".into(),
                "photos:read".into(),
                "groups:read".into(),
                "grants:manage".into(),
                "invites:create_guest".into(),
                "blobs:read_referenced".into(),
            ]),
            vec!["albums".to_string(), "photos".to_string()]
        );
    }

    #[test]
    fn blob_path_validation_rejects_traversal() {
        assert_eq!(validate_blob_path("blobs/bl123").unwrap(), "blobs/bl123");
        assert_eq!(validate_blob_path("/blobs/bl123").unwrap(), "blobs/bl123");
        assert!(validate_blob_path("tasks/tk1").is_err());
        assert!(validate_blob_path("blobs/").is_err());
        assert!(validate_blob_path("blobs/../secrets").is_err());
        assert!(validate_blob_path("blobs/bl1?foo=bar").is_err());
        assert!(validate_blob_path("blobs/bl1:download").is_err());

        assert_eq!(
            build_blob_download_path("blobs/bl1", "", "").unwrap(),
            "v1/blobs/bl1:download"
        );
        assert_eq!(
            build_blob_download_path("blobs/bl1", "thumb", "webp").unwrap(),
            "v1/blobs/bl1:download?variant=thumb&format=webp"
        );
        assert!(build_blob_download_path("blobs/bl1", "giant", "").is_err());
        assert!(build_blob_download_path("blobs/bl1", "thumb", "bmp").is_err());
    }

    #[test]
    fn parse_invite_link_supports_direct_per_app_and_custom_scheme_handoff() {
        let p1 = parse_invite_link("https://ellis.example.com/i/inv_abc#sec123".into()).unwrap();
        assert_eq!(p1.homestead, "https://ellis.example.com");
        assert_eq!(p1.invite_id, "inv_abc");
        assert_eq!(p1.app_id, None);
        assert_eq!(p1.secret, "sec123");

        let p2 = parse_invite_link(
            "https://ellis.example.com/apps/family-photos/i/inv_xyz#sec456".into(),
        )
        .unwrap();
        assert_eq!(p2.homestead, "https://ellis.example.com");
        assert_eq!(p2.invite_id, "inv_xyz");
        assert_eq!(p2.app_id.as_deref(), Some("family-photos"));
        assert_eq!(p2.secret, "sec456");

        let p3 = parse_invite_link(
            "app.familyphotos:/invite?url=https%3A%2F%2Fellis.example.com%2Fapps%2Ffamily-photos%2Fi%2Finv_xyz%23sec456".into(),
        )
        .unwrap();
        assert_eq!(p3, p2);

        let p4 = parse_invite_link(
            "app.familyphotos://invite?url=http%3A%2F%2Fellis.local%3A8787%2Fi%2Finv_lan%23sec789"
                .into(),
        )
        .unwrap();
        assert_eq!(p4.homestead, "http://ellis.local:8787");
        assert_eq!(p4.invite_id, "inv_lan");
        assert_eq!(p4.app_id, None);
        assert_eq!(p4.secret, "sec789");

        // Reject missing secret, missing inner url, and nested custom-scheme recursion.
        assert!(parse_invite_link("https://ellis.example.com/i/inv_abc".into()).is_err());
        assert!(parse_invite_link("app.familyphotos:/invite?url=app.familyphotos:/invite".into()).is_err());
        assert!(parse_invite_link("https://ellis.example.com/not-an-invite#sec".into()).is_err());
    }
}

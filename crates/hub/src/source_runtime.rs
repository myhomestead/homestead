//! Isolated one-way QuickJS runtime for Source plugins (`kind: "source"`).
//!
//! Strictly enforces the one-way airlock:
//! - NO `homestead.records`, `homestead.links`, `homestead.blobs.read*`,
//!   `homestead.surfaces`, or `homestead.ai`.
//! - `homestead.net.{fetch, fetchToBlob}` enforce exact hostname allowlists,
//!   HTTPS-only, DNS SSRF private-IP blocking, and host-side credential
//!   injection (JS never reads raw OAuth tokens or API keys).
//! - `homestead.fs.*` is exposed ONLY when `capabilities.fs` is declared and
//!   jailed strictly inside the pipeline's admin-configured directory.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Read;
use std::net::{IpAddr, ToSocketAddrs};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use base64::Engine;
use homestead_core::ingest::{IngestItem, SourceManifest};
use homestead_core::{Error, Result};
use rquickjs::{Context, Ctx, Exception, Function, Runtime as JsRuntime, Value as JsValue};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::Hub;

const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
const JS_TIME_LIMIT: Duration = Duration::from_secs(10);
const NET_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_HOST_CALLS: u32 = 2_000;
const MAX_HTTP_CALLS: u32 = 100;
const MAX_EMITTED_ITEMS: usize = 250;
const MAX_LOG_LINES: usize = 500;
const MAX_FETCH_BODY_BYTES: usize = 10 * 1024 * 1024;
const MAX_BLOB_FETCH_BYTES: usize = 50 * 1024 * 1024;
const MAX_FS_LIST_ENTRIES: usize = 1_000;

/// One offline HTTP mock fixture used during sandbox Source testing (Task 24).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockHttpFixture {
    /// Substring or exact URL match against the requested URL.
    pub match_url: String,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default = "default_ok_status")]
    pub status: u16,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub body_text: Option<String>,
    #[serde(default)]
    pub body_base64: Option<String>,
}

fn default_ok_status() -> u16 {
    200
}

/// Execution options for a single Source plugin invocation.
#[derive(Clone, Default)]
pub struct SourceRunOptions {
    /// True during dry-run preview (`event.type === "preview"`): suppresses
    /// persistent `homestead.state.update` writes.
    pub preview: bool,
    /// When set, `homestead.net.*` runs completely offline against these fixtures
    /// (still enforcing `capabilities.network.allow`!).
    pub mock_http: Option<Vec<MockHttpFixture>>,
    /// Explicit folder root for `capabilities.fs` (overriding pipeline `folder_path`
    /// during sandbox testing).
    pub folder_override: Option<PathBuf>,
    /// Initial state override for sandbox testing (never persisted to `Store`).
    pub ephemeral_state: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceExecutionResult {
    pub emitted: Vec<IngestItem>,
    pub deleted_ids: Vec<String>,
    pub logs: Vec<String>,
    pub next_state: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Strictly jailed directory wrapper for `capabilities.fs`.
#[derive(Clone)]
pub struct FolderJail {
    canonical_root: PathBuf,
    allow_archive: bool,
}

impl FolderJail {
    pub fn open(root: impl AsRef<Path>, allow_archive: bool) -> Result<Self> {
        let canonical_root = std::fs::canonicalize(root.as_ref()).map_err(|e| {
            Error::FailedPrecondition(format!(
                "watched folder \"{}\" is not accessible: {e}",
                root.as_ref().display()
            ))
        })?;
        if !canonical_root.is_dir() {
            return Err(Error::FailedPrecondition(format!(
                "watched folder \"{}\" is not a directory",
                canonical_root.display()
            )));
        }
        Ok(Self {
            canonical_root,
            allow_archive,
        })
    }

    pub fn root(&self) -> &Path {
        &self.canonical_root
    }

    /// Resolves a relative path strictly inside the canonical root, rejecting
    /// `..`, absolute paths, null bytes, and symlinks escaping the jail.
    pub fn resolve_existing(&self, rel: &str) -> Result<PathBuf> {
        let clean_rel = sanitize_rel_path(rel)?;
        let candidate = self.canonical_root.join(&clean_rel);
        let canonical = std::fs::canonicalize(&candidate).map_err(|e| {
            Error::NotFound(format!("folder entry \"{rel}\" is not readable: {e}"))
        })?;
        if !canonical.starts_with(&self.canonical_root) {
            return Err(Error::PermissionDenied(format!(
                "path \"{rel}\" escapes the configured folder"
            )));
        }
        Ok(canonical)
    }

    pub fn list(&self, subpath: Option<&str>) -> Result<Vec<Value>> {
        let start = match subpath.map(str::trim).filter(|s| !s.is_empty()) {
            Some(sub) => self.resolve_existing(sub)?,
            None => self.canonical_root.clone(),
        };
        if !start.is_dir() {
            return Err(Error::invalid("fs.list target is not a directory"));
        }
        let mut out = Vec::new();
        self.walk_dir(&start, &mut out)?;
        Ok(out)
    }

    fn walk_dir(&self, dir: &Path, out: &mut Vec<Value>) -> Result<()> {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .map_err(|e| Error::Internal(format!("can't read folder: {e}")))?
            .filter_map(|e| e.ok())
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if out.len() >= MAX_FS_LIST_ENTRIES {
                break;
            }
            let path = entry.path();
            let Ok(canonical) = std::fs::canonicalize(&path) else {
                continue;
            };
            if !canonical.starts_with(&self.canonical_root) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&canonical) else {
                continue;
            };
            let rel = canonical
                .strip_prefix(&self.canonical_root)
                .unwrap_or(&canonical)
                .to_string_lossy()
                .replace('\\', "/");
            if meta.is_dir() {
                self.walk_dir(&canonical, out)?;
            } else if meta.is_file() {
                let name = canonical
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                let mtime_secs = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                out.push(json!({
                    "path": rel,
                    "name": name,
                    "is_dir": false,
                    "bytes": meta.len(),
                    "mtime": mtime_secs,
                    "mime_type": guess_mime_from_name(&name),
                }));
            }
        }
        Ok(())
    }

    pub fn archive(&self, rel: &str, dest_subfolder: Option<&str>) -> Result<String> {
        if !self.allow_archive {
            return Err(Error::PermissionDenied(
                "this source only has read-only folder access".into(),
            ));
        }
        let src = self.resolve_existing(rel)?;
        if !src.is_file() {
            return Err(Error::invalid(format!("\"{rel}\" is not a file")));
        }
        let sub = dest_subfolder
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Imported");
        let clean_sub = sanitize_rel_path(sub)?;
        let clean_rel = sanitize_rel_path(rel)?;
        let dest_dir = self.canonical_root.join(&clean_sub);
        let mut target = dest_dir.join(&clean_rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| Error::Internal(format!("can't create archive folder: {e}")))?;
        }
        if target.exists() {
            let stem = target
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("file")
                .to_string();
            let ext = target
                .extension()
                .and_then(|s| s.to_str())
                .map(|e| format!(".{e}"))
                .unwrap_or_default();
            let parent = target.parent().unwrap_or(&dest_dir).to_path_buf();
            for n in 2..=10_000 {
                let cand = parent.join(format!("{stem}-{n}{ext}"));
                if !cand.exists() {
                    target = cand;
                    break;
                }
            }
        }
        std::fs::rename(&src, &target)
            .map_err(|e| Error::Internal(format!("can't archive file \"{rel}\": {e}")))?;
        let final_rel = target
            .strip_prefix(&self.canonical_root)
            .unwrap_or(&target)
            .to_string_lossy()
            .replace('\\', "/");
        Ok(final_rel)
    }
}

fn sanitize_rel_path(rel: &str) -> Result<PathBuf> {
    if rel.is_empty() || rel.contains('\0') {
        return Err(Error::invalid("relative path cannot be empty"));
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return Err(Error::PermissionDenied(format!(
            "absolute path \"{rel}\" is not allowed inside watched folder"
        )));
    }
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(Error::PermissionDenied(format!(
                    "path \"{rel}\" cannot traverse outside the watched folder"
                )));
            }
        }
    }
    if out.as_os_str().is_empty() {
        return Err(Error::invalid("relative path cannot be empty"));
    }
    Ok(out)
}

pub fn guess_mime_from_name(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "txt" | "md" => "text/plain",
        "html" | "htm" => "text/html",
        "csv" => "text/csv",
        "json" => "application/json",
        "xml" => "application/xml",
        "eml" => "message/rfc822",
        "ics" => "text/calendar",
        _ => "application/octet-stream",
    }
}

/// Checks whether an IP address is private, loopback, link-local, or otherwise non-public.
pub fn is_blocked_ssrf_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_multicast()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64) // CGNAT 100.64.0.0/10
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00 // ULA fc00::/7
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
                || v6.to_ipv4_mapped().is_some_and(|v4| is_blocked_ssrf_ip(IpAddr::V4(v4)))
        }
    }
}

fn check_allowed_url(manifest: &SourceManifest, raw_url: &str) -> Result<(String, String)> {
    let Some(net) = &manifest.capabilities.network else {
        return Err(Error::PermissionDenied(
            "this source does not declare network capability".into(),
        ));
    };
    let parsed = url::Url::parse(raw_url)
        .map_err(|e| Error::invalid(format!("invalid request URL \"{raw_url}\": {e}")))?;
    if parsed.scheme() != "https" {
        return Err(Error::PermissionDenied(
            "source network requests must use https://".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| Error::invalid("request URL has no host"))?
        .to_ascii_lowercase();
    if !net.allow.iter().any(|allowed| allowed == &host) {
        return Err(Error::PermissionDenied(format!(
            "host \"{host}\" is not in this source's network.allow list"
        )));
    }
    Ok((host, parsed.to_string()))
}

fn check_ssrf_dns(host: &str, port: u16) -> Result<()> {
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| Error::FailedPrecondition(format!("DNS lookup failed for {host}: {e}")))?;
    let mut saw_any = false;
    for addr in addrs {
        saw_any = true;
        if is_blocked_ssrf_ip(addr.ip()) {
            return Err(Error::PermissionDenied(format!(
                "host \"{host}\" resolved to blocked private address {}",
                addr.ip()
            )));
        }
    }
    if !saw_any {
        return Err(Error::FailedPrecondition(format!(
            "host \"{host}\" resolved to no addresses"
        )));
    }
    Ok(())
}

/// Extracts a dot-separated field path (e.g. `"data"` or `"attachment.contentBytes"`) from JSON.
fn json_dot_path<'a>(val: &'a Value, path: &str) -> Option<&'a str> {
    let mut cur = val;
    for seg in path.split('.') {
        cur = cur.get(seg)?;
    }
    cur.as_str()
}

fn decode_base64_variant(raw: &str, encoding: &str) -> Result<Vec<u8>> {
    let cleaned: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    match encoding {
        "base64url" => base64::engine::general_purpose::URL_SAFE
            .decode(&cleaned)
            .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&cleaned))
            .map_err(|e| Error::invalid(format!("invalid base64url payload: {e}"))),
        "base64" => base64::engine::general_purpose::STANDARD
            .decode(&cleaned)
            .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&cleaned))
            .map_err(|e| Error::invalid(format!("invalid base64 payload: {e}"))),
        other => Err(Error::invalid(format!(
            "unsupported extract_json_base64 encoding \"{other}\" (use base64 or base64url)"
        ))),
    }
}

struct IoClock {
    started: Instant,
    js_limit: Duration,
    in_io: AtomicBool,
    io_paused: Mutex<Duration>,
}

struct PauseIo<'a> {
    clock: &'a IoClock,
    t0: Instant,
}

impl Drop for PauseIo<'_> {
    fn drop(&mut self) {
        let elapsed = self.t0.elapsed();
        if let Ok(mut paused) = self.clock.io_paused.lock() {
            *paused = paused.saturating_add(elapsed);
        }
        self.clock.in_io.store(false, Ordering::Release);
    }
}

const SOURCE_PRELUDE: &str = r#"
(function () {
  const raw = globalThis.__hs_src_call;
  const rawLog = globalThis.__hs_src_log;
  const hasFs = !!globalThis.__hs_has_fs;
  delete globalThis.__hs_src_call;
  delete globalThis.__hs_src_log;
  delete globalThis.__hs_has_fs;

  const call = (method, ...args) => JSON.parse(raw(method, JSON.stringify(args)));
  const text = (v) => (typeof v === "string" ? v : JSON.stringify(v));
  const log = (...args) => rawLog(args.map(text).join(" "));

  const homestead = {
    net: Object.freeze({
      fetch: (url, opts = {}) => {
        const res = call("net.fetch", url, opts);
        return {
          status: res.status,
          ok: res.status >= 200 && res.status < 300,
          headers: res.headers || {},
          text: () => res.body_text,
          json: () => JSON.parse(res.body_text),
        };
      },
      fetchToBlob: (url, opts = {}) => call("net.fetchToBlob", url, opts),
    }),
    blobs: Object.freeze({
      putText: (content, opts = {}) => call("blobs.putText", content, opts),
    }),
    state: Object.freeze({
      get: () => call("state.get"),
      update: (patch) => call("state.update", patch),
    }),
    ingest: Object.freeze({
      emit: (item) => call("ingest.emit", item),
      delete: (externalId) => call("ingest.delete", externalId),
    }),
    log,
  };
  if (hasFs) {
    homestead.fs = Object.freeze({
      list: (subpath) => call("fs.list", subpath || null),
      importToBlob: (relPath) => call("fs.importToBlob", relPath),
      archive: (relPath, destSubfolder) => call("fs.archive", relPath, destSubfolder || null),
    });
  }
  globalThis.homestead = Object.freeze(homestead);
  globalThis.console = Object.freeze({ log, info: log, warn: log, error: log });
})();
"#;

/// Executes a Source plugin handler inside the isolated one-way QuickJS runtime.
#[allow(clippy::too_many_arguments)]
pub fn execute_source(
    hub: Arc<Hub>,
    pipeline_id: Option<&str>,
    manifest: &SourceManifest,
    script: &str,
    event: &Value,
    opts: SourceRunOptions,
) -> SourceExecutionResult {
    let folder_jail = if let Some(fs_cap) = &manifest.capabilities.fs {
        let folder = opts.folder_override.clone().or_else(|| {
            pipeline_id
                .and_then(|pid| hub.store.pipeline(pid).ok())
                .and_then(|p| p.folder_path)
                .map(PathBuf::from)
        });
        match folder {
            Some(path) => match FolderJail::open(path, fs_cap.mode == "read_and_archive") {
                Ok(j) => Some(j),
                Err(e) => {
                    return SourceExecutionResult {
                        emitted: vec![],
                        deleted_ids: vec![],
                        logs: vec![],
                        next_state: json!({}),
                        error: Some(e.to_string()),
                    };
                }
            },
            None => None,
        }
    } else {
        None
    };

    let initial_state = opts.ephemeral_state.clone().unwrap_or_else(|| {
        pipeline_id
            .and_then(|pid| hub.store.source_state(pid).ok())
            .unwrap_or_else(|| json!({}))
    });

    let js = match JsRuntime::new() {
        Ok(r) => r,
        Err(e) => {
            return SourceExecutionResult {
                emitted: vec![],
                deleted_ids: vec![],
                logs: vec![],
                next_state: initial_state,
                error: Some(format!("can't start source JS runtime: {e}")),
            };
        }
    };
    js.set_memory_limit(MEMORY_LIMIT);

    let clock = Arc::new(IoClock {
        started: Instant::now(),
        js_limit: JS_TIME_LIMIT,
        in_io: AtomicBool::new(false),
        io_paused: Mutex::new(Duration::ZERO),
    });
    let clock_irq = clock.clone();
    js.set_interrupt_handler(Some(Box::new(move || {
        if clock_irq.in_io.load(Ordering::Acquire) {
            return false;
        }
        let paused = *clock_irq.io_paused.lock().expect("io clock lock");
        clock_irq.started.elapsed().saturating_sub(paused) > clock_irq.js_limit
    })));

    let ctx = match Context::full(&js) {
        Ok(c) => c,
        Err(e) => {
            return SourceExecutionResult {
                emitted: vec![],
                deleted_ids: vec![],
                logs: vec![],
                next_state: initial_state,
                error: Some(format!("can't create source JS context: {e}")),
            };
        }
    };

    let emitted = Rc::new(RefCell::new(Vec::<IngestItem>::new()));
    let deleted_ids = Rc::new(RefCell::new(Vec::<String>::new()));
    let logs = Rc::new(RefCell::new(Vec::<String>::new()));
    let state_buf = Rc::new(RefCell::new(initial_state));
    let calls = Rc::new(Cell::new(0u32));
    let http_calls = Rc::new(Cell::new(0u32));

    let manifest_cloned = manifest.clone();
    let pipeline_owned = pipeline_id.map(str::to_string);
    let actor = format!("sources/{}", manifest.id);

    let run_res: std::result::Result<(), String> = ctx.with(|ctx| {
        let globals = ctx.globals();
        globals
            .set("__hs_has_fs", folder_jail.is_some())
            .map_err(|e| e.to_string())?;

        let logs_cb = logs.clone();
        let log_fn = Function::new(ctx.clone(), move |msg: String| {
            let mut l = logs_cb.borrow_mut();
            if l.len() < MAX_LOG_LINES {
                l.push(msg);
            }
        })
        .map_err(|e| e.to_string())?;
        globals.set("__hs_src_log", log_fn).map_err(|e| e.to_string())?;

        let emitted_cb = emitted.clone();
        let deleted_cb = deleted_ids.clone();
        let state_cb = state_buf.clone();
        let calls_cb = calls.clone();
        let http_calls_cb = http_calls.clone();
        let clock_cb = clock.clone();
        let hub_cb = hub.clone();
        let jail_cb = folder_jail.clone();
        let mock_http_cb = opts.mock_http.clone();
        let preview = opts.preview;
        let persist_state = !preview && opts.ephemeral_state.is_none();

        let dispatch = Function::new(ctx.clone(), move |ctx: Ctx<'_>, method: String, args_json: String| {
            let count = calls_cb.get() + 1;
            if count > MAX_HOST_CALLS {
                return Err(Exception::throw_message(
                    &ctx,
                    "source handler exceeded host call limit",
                ));
            }
            calls_cb.set(count);

            let args: Vec<Value> = serde_json::from_str(&args_json)
                .map_err(|e| Exception::throw_message(&ctx, &format!("bad arguments: {e}")))?;

            let res: Result<Value> = (|| match method.as_str() {
                "state.get" => Ok(state_cb.borrow().clone()),
                "state.update" => {
                    let patch = args.first().cloned().unwrap_or_else(|| json!({}));
                    if !patch.is_object() {
                        return Err(Error::invalid("state.update requires a JSON object"));
                    }
                    let mut st = state_cb.borrow_mut();
                    homestead_core::merge::apply(&mut st, &patch);
                    if persist_state {
                        if let Some(pid) = pipeline_owned.as_deref() {
                            hub_cb.store.update_source_state(pid, &patch)?;
                        }
                    }
                    Ok(st.clone())
                }
                "ingest.emit" => {
                    let raw = args.first().cloned().unwrap_or(Value::Null);
                    let item: IngestItem = serde_json::from_value(raw)
                        .map_err(|e| Error::invalid(format!("invalid ingest item: {e}")))?;
                    item.validate()?;
                    let mut list = emitted_cb.borrow_mut();
                    if list.len() >= MAX_EMITTED_ITEMS {
                        return Err(Error::ResourceExhausted(format!(
                            "source run exceeded {MAX_EMITTED_ITEMS} emitted items"
                        )));
                    }
                    list.push(item);
                    Ok(json!({ "ok": true, "count": list.len() }))
                }
                "ingest.delete" => {
                    let ext_id = args
                        .first()
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| Error::invalid("ingest.delete requires external_id"))?;
                    deleted_cb.borrow_mut().push(ext_id.to_string());
                    Ok(json!({ "ok": true }))
                }
                "blobs.putText" => {
                    let content = args
                        .first()
                        .and_then(Value::as_str)
                        .ok_or_else(|| Error::invalid("blobs.putText requires string content"))?;
                    let opts_val = args.get(1).cloned().unwrap_or_else(|| json!({}));
                    let mime = opts_val
                        .get("mime_type")
                        .and_then(Value::as_str)
                        .unwrap_or("text/plain");
                    let blob = hub_cb
                        .store
                        .put_blob(content.as_bytes(), mime, "household", &actor)?;
                    Ok(json!({
                        "blob": blob.path,
                        "sha256": blob.sha256,
                        "bytes": blob.size_bytes,
                        "mime_type": blob.content_type,
                    }))
                }
                "fs.list" => {
                    let jail = jail_cb.as_ref().ok_or_else(|| {
                        Error::PermissionDenied("folder capability is not configured".into())
                    })?;
                    let sub = args.first().and_then(Value::as_str);
                    Ok(Value::Array(jail.list(sub)?))
                }
                "fs.importToBlob" => {
                    let jail = jail_cb.as_ref().ok_or_else(|| {
                        Error::PermissionDenied("folder capability is not configured".into())
                    })?;
                    let rel = args
                        .first()
                        .and_then(Value::as_str)
                        .ok_or_else(|| Error::invalid("fs.importToBlob requires relative path"))?;
                    clock_cb.in_io.store(true, Ordering::Release);
                    let _pause = PauseIo { clock: &clock_cb, t0: Instant::now() };
                    let full = jail.resolve_existing(rel)?;
                    let meta = std::fs::metadata(&full)
                        .map_err(|e| Error::NotFound(format!("can't stat \"{rel}\": {e}")))?;
                    if !meta.is_file() {
                        return Err(Error::invalid(format!("\"{rel}\" is not a file")));
                    }
                    if meta.len() as usize > homestead_core::blob::MAX_BLOB_BYTES {
                        return Err(Error::invalid("file exceeds Homestead blob size limit"));
                    }
                    let bytes = std::fs::read(&full)
                        .map_err(|e| Error::Internal(format!("can't read \"{rel}\": {e}")))?;
                    let file_name = full
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("file")
                        .to_string();
                    let mime = guess_mime_from_name(&file_name);
                    let blob = hub_cb.store.put_blob(&bytes, mime, "household", &actor)?;
                    let mtime = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    Ok(json!({
                        "blob": blob.path,
                        "sha256": blob.sha256,
                        "bytes": blob.size_bytes,
                        "mime_type": blob.content_type,
                        "file_name": file_name,
                        "mtime": mtime,
                    }))
                }
                "fs.archive" => {
                    let jail = jail_cb.as_ref().ok_or_else(|| {
                        Error::PermissionDenied("folder capability is not configured".into())
                    })?;
                    let rel = args
                        .first()
                        .and_then(Value::as_str)
                        .ok_or_else(|| Error::invalid("fs.archive requires relative path"))?;
                    let dest = args.get(1).and_then(Value::as_str);
                    if preview {
                        return Ok(json!({ "archived_to": rel, "preview": true }));
                    }
                    let moved = jail.archive(rel, dest)?;
                    Ok(json!({ "archived_to": moved }))
                }
                "net.fetch" | "net.fetchToBlob" => {
                    let hc = http_calls_cb.get() + 1;
                    if hc > MAX_HTTP_CALLS {
                        return Err(Error::ResourceExhausted(format!(
                            "source run exceeded {MAX_HTTP_CALLS} HTTP requests"
                        )));
                    }
                    http_calls_cb.set(hc);
                    let url_str = args
                        .first()
                        .and_then(Value::as_str)
                        .ok_or_else(|| Error::invalid("net request requires URL string"))?;
                    let opts_val = args.get(1).cloned().unwrap_or_else(|| json!({}));

                    clock_cb.in_io.store(true, Ordering::Release);
                    let _pause = PauseIo { clock: &clock_cb, t0: Instant::now() };

                    execute_net_call(
                        &hub_cb,
                        pipeline_owned.as_deref(),
                        &manifest_cloned,
                        &actor,
                        method == "net.fetchToBlob",
                        url_str,
                        &opts_val,
                        mock_http_cb.as_deref(),
                    )
                }
                other => Err(Error::invalid(format!("unknown source host method \"{other}\""))),
            })();

            match res {
                Ok(v) => serde_json::to_string(&v)
                    .map_err(|e| Exception::throw_message(&ctx, &e.to_string())),
                Err(e) => Err(Exception::throw_message(&ctx, &e.to_string())),
            }
        })
        .map_err(|e| e.to_string())?;

        globals
            .set("__hs_src_call", dispatch)
            .map_err(|e| e.to_string())?;

        ctx.eval::<(), _>(SOURCE_PRELUDE)
            .map_err(|_| exception_text(&ctx))?;
        ctx.eval::<(), _>(script)
            .map_err(|_| exception_text(&ctx))?;

        let event_json = serde_json::to_string(event).map_err(|e| e.to_string())?;
        let runner = format!("(function() {{ return run({event_json}); }})()");
        let val: JsValue = ctx.eval(runner).map_err(|_| exception_text(&ctx))?;
        if let Some(promise) = val.into_promise() {
            let _: JsValue = promise.finish().map_err(|_| exception_text(&ctx))?;
        }
        Ok(())
    });

    let out = SourceExecutionResult {
        emitted: emitted.borrow().clone(),
        deleted_ids: deleted_ids.borrow().clone(),
        logs: logs.borrow().clone(),
        next_state: state_buf.borrow().clone(),
        error: run_res.err(),
    };
    out
}

#[allow(clippy::too_many_arguments)]
fn execute_net_call(
    hub: &Hub,
    pipeline_id: Option<&str>,
    manifest: &SourceManifest,
    actor: &str,
    to_blob: bool,
    raw_url: &str,
    opts: &Value,
    mock_http: Option<&[MockHttpFixture]>,
) -> Result<Value> {
    let (host, mut full_url) = check_allowed_url(manifest, raw_url)?;
    let method = opts
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .to_ascii_uppercase();
    if !matches!(method.as_str(), "GET" | "POST" | "HEAD") {
        return Err(Error::PermissionDenied(format!(
            "source network method \"{method}\" is not permitted (only GET, POST, HEAD)"
        )));
    }

    // Append optional query params safely
    if let Some(qobj) = opts.get("query").and_then(Value::as_object) {
        let mut parsed = url::Url::parse(&full_url)
            .map_err(|e| Error::invalid(format!("invalid URL: {e}")))?;
        {
            let mut pairs = parsed.query_pairs_mut();
            for (k, v) in qobj {
                if let Some(s) = v.as_str() {
                    pairs.append_pair(k, s);
                } else if !v.is_null() {
                    pairs.append_pair(k, &v.to_string());
                }
            }
        }
        full_url = parsed.to_string();
    }

    // Offline sandbox mock mode (Task 24)
    if let Some(fixtures) = mock_http {
        let matched = fixtures.iter().find(|f| {
            let method_ok = f
                .method
                .as_deref()
                .is_none_or(|m| m.eq_ignore_ascii_case(&method));
            method_ok && (full_url == f.match_url || full_url.contains(&f.match_url))
        });
        let Some(fx) = matched else {
            return Err(Error::FailedPrecondition(format!(
                "sandbox offline mode: no mock_http fixture matched {method} {full_url}"
            )));
        };
        let bytes = if let Some(b64) = &fx.body_base64 {
            decode_base64_variant(b64, "base64")?
        } else {
            fx.body_text.clone().unwrap_or_default().into_bytes()
        };
        return finalize_net_response(hub, actor, to_blob, fx.status, &fx.headers, &bytes, opts);
    }

    // Inject hub-managed credentials on allowlisted host
    let mut injected_headers: Vec<(String, String)> = Vec::new();
    if let (Some(auth), Some(pid)) = (&manifest.capabilities.auth, pipeline_id) {
        match auth.kind.as_str() {
            "none" => {}
            "api_key" => {
                let secrets = hub.store.source_secrets(pid);
                let key = secrets
                    .api_key
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        Error::FailedPrecondition("API key is not configured for this pipeline".into())
                    })?;
                if let Some(inj) = &auth.inject {
                    if let Some(h) = &inj.header {
                        let prefix = inj.prefix.as_deref().unwrap_or("");
                        injected_headers.push((h.clone(), format!("{prefix}{key}")));
                    } else if let Some(qp) = &inj.query_param {
                        let mut parsed = url::Url::parse(&full_url)
                            .map_err(|e| Error::invalid(e.to_string()))?;
                        parsed.query_pairs_mut().append_pair(qp, key);
                        full_url = parsed.to_string();
                    }
                } else {
                    injected_headers.push(("Authorization".into(), format!("Bearer {key}")));
                }
            }
            "basic" => {
                let secrets = hub.store.source_secrets(pid);
                let user = secrets.basic_username.as_deref().unwrap_or("");
                let pass = secrets.basic_password.as_deref().unwrap_or("");
                if user.is_empty() && pass.is_empty() {
                    return Err(Error::FailedPrecondition(
                        "Basic auth credentials are not configured for this pipeline".into(),
                    ));
                }
                let encoded =
                    base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
                injected_headers.push(("Authorization".into(), format!("Basic {encoded}")));
            }
            "oauth2" => {
                let token = crate::source_oauth::ensure_valid_access_token(hub, pid, auth)?;
                let header = auth
                    .inject
                    .as_ref()
                    .and_then(|i| i.header.as_deref())
                    .unwrap_or("Authorization");
                let prefix = auth
                    .inject
                    .as_ref()
                    .and_then(|i| i.prefix.as_deref())
                    .unwrap_or("Bearer ");
                injected_headers.push((header.to_string(), format!("{prefix}{token}")));
            }
            _ => {}
        }
    }

    // Rewrite HTTPS origin ONLY if an explicit test override was registered on Hub.
    let rewritten = hub.source_oauth.rewrite_url(&full_url);
    let is_test_override = rewritten != full_url;
    if !is_test_override {
        let parsed = url::Url::parse(&rewritten).map_err(|e| Error::invalid(e.to_string()))?;
        let port = parsed.port_or_known_default().unwrap_or(443);
        check_ssrf_dns(&host, port)?;
    }

    let agent = ureq::AgentBuilder::new()
        .timeout(NET_TIMEOUT)
        .redirects(0)
        .build();
    let mut req = agent.request(&method, &rewritten);
    if let Some(hobj) = opts.get("headers").and_then(Value::as_object) {
        for (k, v) in hobj {
            if k.eq_ignore_ascii_case("authorization") {
                continue; // Auth headers are host-managed only
            }
            if let Some(s) = v.as_str() {
                req = req.set(k, s);
            }
        }
    }
    for (k, v) in &injected_headers {
        req = req.set(k, v);
    }

    let resp = match opts.get("body") {
        Some(Value::String(s)) => req.send_string(s),
        Some(v) if !v.is_null() => req.send_json(v.clone()),
        _ => req.call(),
    };
    let (status, resp_headers, bytes) = match resp {
        Ok(r) => read_ureq_response(r, if to_blob { MAX_BLOB_FETCH_BYTES } else { MAX_FETCH_BODY_BYTES })?,
        Err(ureq::Error::Status(code, r)) => {
            let (_, hdrs, body) = read_ureq_response(r, 256 * 1024)?;
            (code, hdrs, body)
        }
        Err(ureq::Error::Transport(e)) => {
            return Err(Error::FailedPrecondition(format!("network request failed: {e}")));
        }
    };

    finalize_net_response(hub, actor, to_blob, status, &resp_headers, &bytes, opts)
}

fn read_ureq_response(
    r: ureq::Response,
    limit: usize,
) -> Result<(u16, HashMap<String, String>, Vec<u8>)> {
    let status = r.status();
    let mut headers = HashMap::new();
    for name in r.headers_names() {
        if let Some(val) = r.header(&name) {
            headers.insert(name.to_ascii_lowercase(), val.to_string());
        }
    }
    let mut buf = Vec::new();
    let mut limited = r.into_reader().take((limit + 1) as u64);
    limited
        .read_to_end(&mut buf)
        .map_err(|e| Error::FailedPrecondition(format!("error reading HTTP body: {e}")))?;
    if buf.len() > limit {
        return Err(Error::invalid(format!(
            "HTTP response exceeded {limit} byte limit"
        )));
    }
    Ok((status, headers, buf))
}

fn finalize_net_response(
    hub: &Hub,
    actor: &str,
    to_blob: bool,
    status: u16,
    headers: &HashMap<String, String>,
    bytes: &[u8],
    opts: &Value,
) -> Result<Value> {
    if !to_blob {
        let body_text = String::from_utf8_lossy(bytes).to_string();
        return Ok(json!({
            "status": status,
            "headers": headers,
            "body_text": body_text,
        }));
    }

    if !(200..300).contains(&status) {
        return Err(Error::FailedPrecondition(format!(
            "fetchToBlob failed with HTTP {status}"
        )));
    }

    let raw_bytes = if let Some(ext) = opts.get("extract_json_base64").and_then(Value::as_object) {
        let path = ext
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::invalid("extract_json_base64 requires path"))?;
        let encoding = ext
            .get("encoding")
            .and_then(Value::as_str)
            .unwrap_or("base64");
        let parsed: Value = serde_json::from_slice(bytes)
            .map_err(|e| Error::invalid(format!("fetchToBlob expected JSON response: {e}")))?;
        let b64 = json_dot_path(&parsed, path).ok_or_else(|| {
            Error::invalid(format!("extract_json_base64 path \"{path}\" not found in JSON"))
        })?;
        decode_base64_variant(b64, encoding)?
    } else {
        bytes.to_vec()
    };

    let mime = opts
        .get("mime_type")
        .and_then(Value::as_str)
        .or_else(|| {
            headers
                .get("content-type")
                .and_then(|ct| ct.split(';').next())
                .map(str::trim)
        })
        .or_else(|| {
            opts.get("file_name")
                .and_then(Value::as_str)
                .map(guess_mime_from_name)
        })
        .unwrap_or("application/octet-stream");

    let blob = hub.store.put_blob(&raw_bytes, mime, "household", actor)?;
    Ok(json!({
        "blob": blob.path,
        "sha256": blob.sha256,
        "bytes": blob.size_bytes,
        "mime_type": blob.content_type,
    }))
}

fn exception_text(ctx: &Ctx<'_>) -> String {
    let v: JsValue = ctx.catch();
    if let Some(ex) = v.as_exception() {
        let msg = ex.message().unwrap_or_default();
        match ex.stack() {
            Some(stack) if !stack.is_empty() => format!("{msg}\n{stack}"),
            _ => msg,
        }
    } else {
        ctx.json_stringify(v)
            .ok()
            .flatten()
            .and_then(|s| s.to_string().ok())
            .unwrap_or_else(|| "the source handler threw an error".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use homestead_core::Store;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn test_hub() -> Arc<Hub> {
        let store = Store::open_in_memory().unwrap();
        Arc::new(
            Hub::new(
                store,
                crate::Config {
                    origin: "http://localhost:8787".into(),
                    setup_code: Some("code".into()),
                    sandbox: None,
                    local_key: None,
                },
            )
            .unwrap(),
        )
    }

    fn net_manifest() -> SourceManifest {
        serde_json::from_value(json!({
            "manifest_version": 1,
            "kind": "source",
            "id": "test-net",
            "display_name": "Test Net",
            "version": "1.0.0",
            "capabilities": {
                "network": { "allow": ["api.example.com"] }
            },
            "emits": ["file"],
            "triggers": [{ "kind": "schedule", "every": "15m", "handler": "sync.js" }]
        }))
        .unwrap()
    }

    #[test]
    fn ssrf_blocks_private_and_loopback_ips() {
        assert!(is_blocked_ssrf_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(is_blocked_ssrf_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))));
        assert!(is_blocked_ssrf_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))));
        assert!(is_blocked_ssrf_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))));
        assert!(is_blocked_ssrf_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(!is_blocked_ssrf_ip(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
    }

    #[test]
    fn source_sandbox_has_no_records_access_and_enforces_allowlist() {
        let hub = test_hub();
        let manifest = net_manifest();

        // Confirm records/ai globals do not exist
        let res = execute_source(
            hub.clone(),
            None,
            &manifest,
            r#"function run() {
                if (typeof homestead.records !== "undefined") throw new Error("records leaked");
                if (typeof homestead.ai !== "undefined") throw new Error("ai leaked");
                if (typeof homestead.blobs.readText !== "undefined") throw new Error("readText leaked");
            }"#,
            &json!({"type": "manual"}),
            SourceRunOptions::default(),
        );
        assert!(res.error.is_none(), "unexpected error: {:?}", res.error);

        // Confirm unlisted host is blocked even with mock_http
        let blocked = execute_source(
            hub,
            None,
            &manifest,
            r#"function run() { homestead.net.fetch("https://evil.example.org/steal"); }"#,
            &json!({"type": "manual"}),
            SourceRunOptions {
                mock_http: Some(vec![MockHttpFixture {
                    match_url: "evil.example.org".into(),
                    method: None,
                    status: 200,
                    headers: HashMap::new(),
                    body_text: Some("ok".into()),
                    body_base64: None,
                }]),
                ..SourceRunOptions::default()
            },
        );
        assert!(blocked
            .error
            .as_deref()
            .is_some_and(|e| e.contains("not in this source's network.allow")));
    }

    #[test]
    fn fetch_to_blob_decodes_base64url_json_and_emits_item() {
        let hub = test_hub();
        let manifest = net_manifest();
        let payload_b64url =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"%PDF-1.4 sample receipt");
        let res = execute_source(
            hub.clone(),
            None,
            &manifest,
            r#"function run(event) {
                const b = homestead.net.fetchToBlob("https://api.example.com/att/1", {
                    mime_type: "application/pdf",
                    file_name: "receipt.pdf",
                    extract_json_base64: { path: "data", encoding: "base64url" }
                });
                homestead.state.update({ cursor: "c2" });
                homestead.ingest.emit({
                    external_id: "ex:1",
                    kind: "file",
                    title: "Receipt",
                    blobs: [{ blob: b.blob, role: "primary", file_name: "receipt.pdf", mime_type: b.mime_type }]
                });
            }"#,
            &json!({"type": "preview", "limit": 5}),
            SourceRunOptions {
                preview: true,
                mock_http: Some(vec![MockHttpFixture {
                    match_url: "https://api.example.com/att/1".into(),
                    method: Some("GET".into()),
                    status: 200,
                    headers: HashMap::new(),
                    body_text: Some(json!({ "data": payload_b64url }).to_string()),
                    body_base64: None,
                }]),
                ..SourceRunOptions::default()
            },
        );
        assert!(res.error.is_none(), "error: {:?}", res.error);
        assert_eq!(res.emitted.len(), 1);
        let blob_path = &res.emitted[0].blobs[0].blob;
        let id = blob_path.strip_prefix("blobs/").unwrap();
        let bytes = hub.store.blob_bytes(id).unwrap();
        assert_eq!(bytes, b"%PDF-1.4 sample receipt");
    }

    #[test]
    fn folder_jail_blocks_traversal_and_archives_safely() {
        let dir = std::env::temp_dir().join(format!("hs-jail-{}", homestead_core::ids::random(8)));
        std::fs::create_dir_all(dir.join("Taxes")).unwrap();
        std::fs::write(dir.join("Taxes/w2.pdf"), b"%PDF-1.4 w2").unwrap();

        let jail = FolderJail::open(&dir, true).unwrap();
        assert!(jail.resolve_existing("../etc/passwd").is_err());
        assert!(jail.resolve_existing("/etc/passwd").is_err());
        let list = jail.list(None).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["path"], "Taxes/w2.pdf");

        let moved = jail.archive("Taxes/w2.pdf", Some("Imported")).unwrap();
        assert_eq!(moved, "Imported/Taxes/w2.pdf");
        assert!(dir.join("Imported/Taxes/w2.pdf").exists());
        assert!(!dir.join("Taxes/w2.pdf").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}

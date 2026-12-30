//! Pluggable blob storage backends for Homestead (`LocalFsBlobBackend` and `S3BlobBackend`).
//!
//! Blobs are always content-addressed by their 64-char lowercase hex SHA-256 hash using a
//! two-character shard prefix (`<sha256[..2]>/<sha256>`). SQLite remains the source of truth
//! for blob metadata, owners, grants, and deduplication; the [`BlobBackend`] stores and serves
//! the raw bytes.
//!
//! `S3BlobBackend` implements AWS Signature Version 4 directly over `ureq` + `sha2`, so it works
//! out of the box with **Cloudflare R2**, AWS S3, Tigris, Backblaze B2, and MinIO without adding
//! heavy cloud SDK dependencies.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};

use crate::blob::MAX_BLOB_BYTES;
use crate::{Error, Result};

const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Result of opening a blob for reading.
pub enum BlobReadStream {
    /// Local filesystem file path (enables zero-copy async `tokio::fs::File` + `Seek` streaming).
    LocalFile(PathBuf),
    /// Streamed reader (e.g. from an S3/R2 HTTP `GET`, already sliced to any requested byte range).
    Reader(Box<dyn Read + Send>),
}

/// Pluggable storage backend for content-addressed blob objects keyed by 64-char hex SHA-256.
pub trait BlobBackend: Send + Sync + fmt::Debug {
    /// Backend kind identifier (e.g. `"local"` or `"s3"`).
    fn kind(&self) -> &'static str;

    /// Safe human-readable summary for startup logs (never contains credentials).
    fn describe(&self) -> String;

    /// Returns `true` if the object for `sha256` already exists in the backend.
    fn exists(&self, sha256: &str) -> Result<bool>;

    /// Persists a staged local temporary file (`temp_path`) whose `sha256` and `size_bytes` have
    /// already been verified.
    ///
    /// Implementations must be idempotent for duplicate hashes and must remove or consume
    /// `temp_path` on both success and failure.
    fn put_from_temp_file(
        &self,
        sha256: &str,
        temp_path: &Path,
        size_bytes: u64,
        content_type: &str,
    ) -> Result<()>;

    /// Reads the entire blob into memory (bounded by `MAX_BLOB_BYTES`).
    fn get_bytes(&self, sha256: &str) -> Result<Vec<u8>>;

    /// Opens the blob for streaming, optionally restricted to an inclusive byte range `(start, end)`.
    fn open_stream(&self, sha256: &str, range: Option<(u64, u64)>) -> Result<BlobReadStream>;

    /// Deletes the object for `sha256`. Must succeed idempotently if the object is already absent.
    fn delete(&self, sha256: &str) -> Result<()>;

    /// Returns the on-disk path when backed by the local filesystem.
    fn local_path(&self, _sha256: &str) -> Option<PathBuf> {
        None
    }
}

/// Configuration for selecting and initializing a [`BlobBackend`].
#[derive(Clone, Debug)]
pub enum BlobBackendConfig {
    /// Default local filesystem backend storing files under `<db>.files` (or custom directory).
    Local { dir: Option<PathBuf> },
    /// S3-compatible object storage (Cloudflare R2, AWS S3, Tigris, Backblaze B2, MinIO).
    S3(S3BlobConfig),
}

impl Default for BlobBackendConfig {
    fn default() -> Self {
        Self::Local { dir: None }
    }
}

impl BlobBackendConfig {
    /// Loads blob backend configuration from `HOMESTEAD_BLOB_*` environment variables.
    ///
    /// - `HOMESTEAD_BLOB_BACKEND`: `"local"` (default), `"s3"`, or `"r2"` (alias for `"s3"`).
    /// - `HOMESTEAD_BLOB_DIR`: optional custom directory when using `"local"`.
    /// - `HOMESTEAD_BLOB_S3_BUCKET`: bucket name (required for `"s3"`/`"r2"`).
    /// - `HOMESTEAD_BLOB_S3_ENDPOINT`: endpoint URL (e.g. `https://<account>.r2.cloudflarestorage.com`).
    /// - `HOMESTEAD_BLOB_S3_REGION`: region (defaults to `"auto"` when endpoint is set, else `"us-east-1"`).
    /// - `HOMESTEAD_BLOB_S3_PREFIX`: optional key prefix inside the bucket.
    /// - `HOMESTEAD_BLOB_S3_ACCESS_KEY_ID` (fallback `AWS_ACCESS_KEY_ID`).
    /// - `HOMESTEAD_BLOB_S3_SECRET_ACCESS_KEY` (fallback `AWS_SECRET_ACCESS_KEY`).
    /// - `HOMESTEAD_BLOB_S3_SESSION_TOKEN` (optional, fallback `AWS_SESSION_TOKEN`).
    /// - `HOMESTEAD_BLOB_S3_PATH_STYLE`: `"true"` (default) or `"false"`.
    pub fn from_env() -> Result<Self> {
        Self::from_env_with_overrides(BlobEnvOverrides::default())
    }

    /// Loads blob backend configuration from environment variables, applying explicit CLI overrides.
    pub fn from_env_with_overrides(overrides: BlobEnvOverrides) -> Result<Self> {
        let env_non_empty = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };

        let raw_kind = overrides
            .backend
            .or_else(|| env_non_empty("HOMESTEAD_BLOB_BACKEND"))
            .unwrap_or_else(|| {
                if overrides.s3_bucket.is_some()
                    || env_non_empty("HOMESTEAD_BLOB_S3_BUCKET").is_some()
                {
                    "s3".to_string()
                } else {
                    "local".to_string()
                }
            });

        match raw_kind.trim().to_ascii_lowercase().as_str() {
            "" | "local" | "fs" => {
                let dir = overrides
                    .local_dir
                    .or_else(|| env_non_empty("HOMESTEAD_BLOB_DIR").map(PathBuf::from));
                Ok(Self::Local { dir })
            }
            "s3" | "r2" => {
                let bucket = overrides
                    .s3_bucket
                    .or_else(|| env_non_empty("HOMESTEAD_BLOB_S3_BUCKET"))
                    .ok_or_else(|| {
                        Error::invalid(
                            "S3/R2 blob backend requires --blob-s3-bucket or HOMESTEAD_BLOB_S3_BUCKET",
                        )
                    })?;
                let endpoint = overrides
                    .s3_endpoint
                    .or_else(|| env_non_empty("HOMESTEAD_BLOB_S3_ENDPOINT"));
                if raw_kind.eq_ignore_ascii_case("r2") && endpoint.is_none() {
                    return Err(Error::invalid(
                        "Cloudflare R2 blob backend requires --blob-s3-endpoint or HOMESTEAD_BLOB_S3_ENDPOINT (e.g. https://<account-id>.r2.cloudflarestorage.com)",
                    ));
                }
                let default_region = if endpoint.is_some() {
                    "auto".to_string()
                } else {
                    "us-east-1".to_string()
                };
                let region = overrides
                    .s3_region
                    .or_else(|| env_non_empty("HOMESTEAD_BLOB_S3_REGION"))
                    .unwrap_or(default_region);
                let prefix = overrides
                    .s3_prefix
                    .or_else(|| env_non_empty("HOMESTEAD_BLOB_S3_PREFIX"))
                    .unwrap_or_default();
                let access_key_id = env_non_empty("HOMESTEAD_BLOB_S3_ACCESS_KEY_ID")
                    .or_else(|| env_non_empty("AWS_ACCESS_KEY_ID"))
                    .ok_or_else(|| {
                        Error::invalid(
                            "S3/R2 blob backend requires HOMESTEAD_BLOB_S3_ACCESS_KEY_ID (or AWS_ACCESS_KEY_ID)",
                        )
                    })?;
                let secret_access_key = env_non_empty("HOMESTEAD_BLOB_S3_SECRET_ACCESS_KEY")
                    .or_else(|| env_non_empty("AWS_SECRET_ACCESS_KEY"))
                    .ok_or_else(|| {
                        Error::invalid(
                            "S3/R2 blob backend requires HOMESTEAD_BLOB_S3_SECRET_ACCESS_KEY (or AWS_SECRET_ACCESS_KEY)",
                        )
                    })?;
                let session_token = env_non_empty("HOMESTEAD_BLOB_S3_SESSION_TOKEN")
                    .or_else(|| env_non_empty("AWS_SESSION_TOKEN"));
                let path_style = overrides.s3_path_style.unwrap_or_else(|| {
                    !matches!(
                        env_non_empty("HOMESTEAD_BLOB_S3_PATH_STYLE")
                            .as_deref()
                            .map(str::to_ascii_lowercase)
                            .as_deref(),
                        Some("false" | "0" | "no")
                    )
                });

                Ok(Self::S3(S3BlobConfig {
                    bucket,
                    endpoint,
                    region,
                    prefix,
                    access_key_id,
                    secret_access_key,
                    session_token,
                    path_style,
                }))
            }
            other => Err(Error::invalid(format!(
                "unsupported blob backend \"{other}\": expected \"local\", \"s3\", or \"r2\""
            ))),
        }
    }

    /// Instantiates the configured [`BlobBackend`].
    pub fn build(self, default_local_dir: PathBuf) -> Result<Arc<dyn BlobBackend>> {
        match self {
            Self::Local { dir } => {
                let target = dir.unwrap_or(default_local_dir);
                Ok(Arc::new(LocalFsBlobBackend::new(target)?))
            }
            Self::S3(cfg) => Ok(Arc::new(S3BlobBackend::new(cfg)?)),
        }
    }
}

/// Optional CLI flag overrides merged on top of `HOMESTEAD_BLOB_*` environment variables.
#[derive(Clone, Debug, Default)]
pub struct BlobEnvOverrides {
    pub backend: Option<String>,
    pub local_dir: Option<PathBuf>,
    pub s3_bucket: Option<String>,
    pub s3_endpoint: Option<String>,
    pub s3_region: Option<String>,
    pub s3_prefix: Option<String>,
    pub s3_path_style: Option<bool>,
}

// ── Local Filesystem Backend ────────────────────────────────────────────────

/// Default content-addressed local filesystem blob backend (`<root>/<sha256[..2]>/<sha256>`).
#[derive(Debug, Clone)]
pub struct LocalFsBlobBackend {
    root: PathBuf,
}

impl LocalFsBlobBackend {
    pub fn new(root: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&root)
            .map_err(|e| Error::Internal(format!("can't create {}: {e}", root.display())))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn object_path(&self, sha256: &str) -> Result<PathBuf> {
        validate_sha256_hex(sha256)?;
        Ok(self.root.join(&sha256[..2]).join(sha256))
    }
}

impl BlobBackend for LocalFsBlobBackend {
    fn kind(&self) -> &'static str {
        "local"
    }

    fn describe(&self) -> String {
        format!("local ({})", self.root.display())
    }

    fn exists(&self, sha256: &str) -> Result<bool> {
        Ok(self.object_path(sha256)?.is_file())
    }

    fn put_from_temp_file(
        &self,
        sha256: &str,
        temp_path: &Path,
        _size_bytes: u64,
        _content_type: &str,
    ) -> Result<()> {
        let cleanup = || {
            let _ = std::fs::remove_file(temp_path);
        };
        let file = match self.object_path(sha256) {
            Ok(p) => p,
            Err(e) => {
                cleanup();
                return Err(e);
            }
        };
        if !file.exists() {
            let dir = file.parent().expect("blob folder");
            if let Err(e) = std::fs::create_dir_all(dir) {
                cleanup();
                return Err(Error::Internal(e.to_string()));
            }
            if let Err(e) = std::fs::rename(temp_path, &file) {
                if std::fs::copy(temp_path, &file).is_err() {
                    cleanup();
                    return Err(Error::Internal(e.to_string()));
                }
                cleanup();
            }
        } else {
            cleanup();
        }
        Ok(())
    }

    fn get_bytes(&self, sha256: &str) -> Result<Vec<u8>> {
        let path = self.object_path(sha256)?;
        std::fs::read(&path)
            .map_err(|e| Error::Internal(format!("file for sha256/{sha256} is missing: {e}")))
    }

    fn open_stream(&self, sha256: &str, _range: Option<(u64, u64)>) -> Result<BlobReadStream> {
        let path = self.object_path(sha256)?;
        if !path.is_file() {
            return Err(Error::Internal(format!(
                "file for sha256/{sha256} is missing"
            )));
        }
        Ok(BlobReadStream::LocalFile(path))
    }

    fn delete(&self, sha256: &str) -> Result<()> {
        let path = self.object_path(sha256)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Error::Internal(format!(
                "failed to remove blob {}: {e}",
                path.display()
            ))),
        }
    }

    fn local_path(&self, sha256: &str) -> Option<PathBuf> {
        self.object_path(sha256).ok()
    }
}

// ── S3 / Cloudflare R2 Backend ──────────────────────────────────────────────

/// Configuration for [`S3BlobBackend`] (Cloudflare R2, AWS S3, Tigris, Backblaze B2, MinIO).
#[derive(Clone)]
pub struct S3BlobConfig {
    pub bucket: String,
    pub endpoint: Option<String>,
    pub region: String,
    pub prefix: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
    pub path_style: bool,
}

impl fmt::Debug for S3BlobConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3BlobConfig")
            .field("bucket", &self.bucket)
            .field("endpoint", &self.endpoint)
            .field("region", &self.region)
            .field("prefix", &self.prefix)
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &"[redacted]")
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| "[redacted]"),
            )
            .field("path_style", &self.path_style)
            .finish()
    }
}

/// S3-compatible object store backend using AWS Signature Version 4.
pub struct S3BlobBackend {
    config: S3BlobConfig,
    base_url: url::Url,
    normalized_prefix: String,
    agent: ureq::Agent,
}

impl fmt::Debug for S3BlobBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3BlobBackend")
            .field("config", &self.config)
            .field("base_url", &self.base_url.as_str())
            .finish()
    }
}

impl S3BlobBackend {
    pub fn new(config: S3BlobConfig) -> Result<Self> {
        let bucket = config.bucket.trim();
        if bucket.is_empty() || bucket.contains('/') || bucket.contains('?') || bucket.contains('#')
        {
            return Err(Error::invalid(format!(
                "invalid S3 bucket name \"{bucket}\""
            )));
        }
        let region = config.region.trim();
        if region.is_empty() {
            return Err(Error::invalid("S3 region must not be empty"));
        }
        if config.access_key_id.trim().is_empty() || config.secret_access_key.is_empty() {
            return Err(Error::invalid(
                "S3 access_key_id and secret_access_key must not be empty",
            ));
        }

        let endpoint_str = match config.endpoint.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            Some(ep) => ep.to_string(),
            None => format!("https://s3.{region}.amazonaws.com"),
        };
        let base_url = url::Url::parse(&endpoint_str)
            .map_err(|e| Error::invalid(format!("invalid S3 endpoint URL \"{endpoint_str}\": {e}")))?;
        if !matches!(base_url.scheme(), "http" | "https") || base_url.host_str().is_none() {
            return Err(Error::invalid(format!(
                "S3 endpoint must be an http:// or https:// URL with a host (got \"{endpoint_str}\")"
            )));
        }

        let normalized_prefix = config.prefix.trim().trim_matches('/').to_string();
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(120))
            .timeout_write(Duration::from_secs(120))
            .build();

        Ok(Self {
            config: S3BlobConfig {
                bucket: bucket.to_string(),
                endpoint: Some(endpoint_str),
                region: region.to_string(),
                prefix: normalized_prefix.clone(),
                access_key_id: config.access_key_id.trim().to_string(),
                secret_access_key: config.secret_access_key,
                session_token: config
                    .session_token
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
                path_style: config.path_style,
            },
            base_url,
            normalized_prefix,
            agent,
        })
    }

    /// Computes the content-addressed S3 object key for `sha256`.
    pub fn object_key(&self, sha256: &str) -> Result<String> {
        validate_sha256_hex(sha256)?;
        let shard = &sha256[..2];
        if self.normalized_prefix.is_empty() {
            Ok(format!("{shard}/{sha256}"))
        } else {
            Ok(format!("{}/{shard}/{sha256}", self.normalized_prefix))
        }
    }

    /// Builds the full request URL, canonical URI, and HTTP `Host` header value for `object_key`.
    fn object_target(&self, object_key: &str) -> Result<(String, String, String)> {
        let mut u = self.base_url.clone();
        let base_path = u.path().trim_end_matches('/').to_string();
        let canonical_uri = if self.config.path_style {
            let mut path = String::new();
            if !base_path.is_empty() {
                path.push_str(&aws_uri_encode(&base_path, false));
            }
            path.push('/');
            path.push_str(&aws_uri_encode(&self.config.bucket, true));
            path.push('/');
            path.push_str(&aws_uri_encode(object_key, false));
            path
        } else {
            let host = u
                .host_str()
                .ok_or_else(|| Error::Internal("S3 endpoint missing host".into()))?
                .to_string();
            let vhost = format!("{}.{host}", self.config.bucket);
            u.set_host(Some(&vhost))
                .map_err(|e| Error::invalid(format!("invalid S3 virtual-hosted bucket URL: {e}")))?;
            let mut path = String::new();
            if !base_path.is_empty() {
                path.push_str(&aws_uri_encode(&base_path, false));
            }
            path.push('/');
            path.push_str(&aws_uri_encode(object_key, false));
            path
        };

        let host_header = format_host_header(&u)?;
        let scheme = u.scheme();
        let full_url = format!("{scheme}://{host_header}{canonical_uri}");
        Ok((full_url, canonical_uri, host_header))
    }

    fn signed_request(
        &self,
        method: &str,
        object_key: &str,
        payload_sha256: &str,
        extra_headers: &[(&str, &str)],
        now: DateTime<Utc>,
    ) -> Result<ureq::Request> {
        let (full_url, canonical_uri, host_header) = self.object_target(object_key)?;
        let sig = sign_s3_v4(
            method,
            &canonical_uri,
            "",
            &host_header,
            payload_sha256,
            extra_headers,
            &self.config.region,
            &self.config.access_key_id,
            &self.config.secret_access_key,
            self.config.session_token.as_deref(),
            now,
        );

        let mut req = self
            .agent
            .request(method, &full_url)
            .set("Host", &host_header)
            .set("x-amz-date", &sig.amz_date)
            .set("x-amz-content-sha256", payload_sha256)
            .set("Authorization", &sig.authorization);
        if let Some(ref tok) = self.config.session_token {
            req = req.set("x-amz-security-token", tok);
        }
        for (k, v) in extra_headers {
            req = req.set(k, v);
        }
        Ok(req)
    }
}

impl BlobBackend for S3BlobBackend {
    fn kind(&self) -> &'static str {
        "s3"
    }

    fn describe(&self) -> String {
        let key_root = if self.normalized_prefix.is_empty() {
            format!("s3://{}", self.config.bucket)
        } else {
            format!("s3://{}/{}", self.config.bucket, self.normalized_prefix)
        };
        format!(
            "{key_root} (endpoint: {}, region: {})",
            self.base_url.as_str().trim_end_matches('/'),
            self.config.region
        )
    }

    fn exists(&self, sha256: &str) -> Result<bool> {
        let key = self.object_key(sha256)?;
        let req = self.signed_request("HEAD", &key, EMPTY_SHA256, &[], Utc::now())?;
        match req.call() {
            Ok(_) => Ok(true),
            Err(ureq::Error::Status(404, _)) => Ok(false),
            Err(e) => Err(s3_error("HEAD", &key, e)),
        }
    }

    fn put_from_temp_file(
        &self,
        sha256: &str,
        temp_path: &Path,
        size_bytes: u64,
        content_type: &str,
    ) -> Result<()> {
        let cleanup = || {
            let _ = std::fs::remove_file(temp_path);
        };
        let res = (|| -> Result<()> {
            let key = self.object_key(sha256)?;
            if self.exists(sha256)? {
                return Ok(());
            }
            let file = std::fs::File::open(temp_path)
                .map_err(|e| Error::Internal(format!("open staged blob for S3 upload: {e}")))?;
            let req = self
                .signed_request("PUT", &key, sha256, &[], Utc::now())?
                .set("Content-Type", content_type)
                .set("Content-Length", &size_bytes.to_string());
            match req.send(file) {
                Ok(_) => Ok(()),
                Err(e) => Err(s3_error("PUT", &key, e)),
            }
        })();
        cleanup();
        res
    }

    fn get_bytes(&self, sha256: &str) -> Result<Vec<u8>> {
        let BlobReadStream::Reader(mut reader) = self.open_stream(sha256, None)? else {
            return Err(Error::Internal("unexpected local stream from S3 backend".into()));
        };
        let mut out = Vec::new();
        let max_allowed = (MAX_BLOB_BYTES as u64).saturating_add(1);
        reader
            .by_ref()
            .take(max_allowed)
            .read_to_end(&mut out)
            .map_err(|e| Error::Internal(format!("read blob from S3 failed: {e}")))?;
        if out.len() > MAX_BLOB_BYTES {
            return Err(Error::Internal(format!(
                "blob sha256/{sha256} exceeds MAX_BLOB_BYTES"
            )));
        }
        Ok(out)
    }

    fn open_stream(&self, sha256: &str, range: Option<(u64, u64)>) -> Result<BlobReadStream> {
        let key = self.object_key(sha256)?;
        let range_val = range.map(|(start, end)| format!("bytes={start}-{end}"));
        let extra: Vec<(&str, &str)> = range_val
            .as_deref()
            .map(|r| vec![("range", r)])
            .unwrap_or_default();
        let req = self.signed_request("GET", &key, EMPTY_SHA256, &extra, Utc::now())?;
        match req.call() {
            Ok(resp) => Ok(BlobReadStream::Reader(Box::new(resp.into_reader()))),
            Err(ureq::Error::Status(404, _)) => Err(Error::Internal(format!(
                "file for sha256/{sha256} is missing in S3"
            ))),
            Err(e) => Err(s3_error("GET", &key, e)),
        }
    }

    fn delete(&self, sha256: &str) -> Result<()> {
        let key = self.object_key(sha256)?;
        let req = self.signed_request("DELETE", &key, EMPTY_SHA256, &[], Utc::now())?;
        match req.call() {
            Ok(_) | Err(ureq::Error::Status(404, _)) => Ok(()),
            Err(e) => Err(s3_error("DELETE", &key, e)),
        }
    }
}

fn s3_error(op: &str, key: &str, err: ureq::Error) -> Error {
    match err {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let snippet = body.trim().chars().take(240).collect::<String>();
            Error::Internal(format!("S3 {op} {key} failed (HTTP {code}): {snippet}"))
        }
        ureq::Error::Transport(t) => Error::Internal(format!("S3 {op} {key} transport error: {t}")),
    }
}

// ── AWS SigV4 Helpers ───────────────────────────────────────────────────────

fn validate_sha256_hex(sha256: &str) -> Result<()> {
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Internal("invalid blob sha256".into()));
    }
    Ok(())
}

fn format_host_header(u: &url::Url) -> Result<String> {
    let host = u
        .host_str()
        .ok_or_else(|| Error::Internal("S3 URL missing host".into()))?;
    let default_port = match u.scheme() {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    };
    match u.port() {
        Some(p) if Some(p) != default_port => Ok(format!("{host}:{p}")),
        _ => Ok(host.to_string()),
    }
}

/// RFC 3986 / AWS SigV4 URI encoding. When `encode_slash` is `false`, `/` is kept unencoded.
fn aws_uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        let is_unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if is_unreserved || (!encode_slash && b == b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_hex(data: &[u8]) -> String {
    hex_lower(&Sha256::digest(data))
}

/// RFC 2104 HMAC-SHA256 using `sha2::Sha256`.
fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let h = Sha256::digest(key);
        k_block[..32].copy_from_slice(&h);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

struct SigV4Headers {
    amz_date: String,
    authorization: String,
}

#[allow(clippy::too_many_arguments)]
fn sign_s3_v4(
    method: &str,
    canonical_uri: &str,
    canonical_query: &str,
    host: &str,
    payload_sha256: &str,
    extra_headers: &[(&str, &str)],
    region: &str,
    access_key_id: &str,
    secret_access_key: &str,
    session_token: Option<&str>,
    now: DateTime<Utc>,
) -> SigV4Headers {
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();

    let mut headers: Vec<(String, String)> = vec![
        ("host".into(), host.to_ascii_lowercase()),
        ("x-amz-content-sha256".into(), payload_sha256.to_string()),
        ("x-amz-date".into(), amz_date.clone()),
    ];
    if let Some(tok) = session_token {
        headers.push(("x-amz-security-token".into(), tok.to_string()));
    }
    for (k, v) in extra_headers {
        headers.push((k.to_ascii_lowercase(), v.trim().to_string()));
    }
    headers.sort_by(|a, b| a.0.cmp(&b.0));

    let mut canonical_headers = String::new();
    let mut signed_names = Vec::with_capacity(headers.len());
    for (k, v) in &headers {
        canonical_headers.push_str(k);
        canonical_headers.push(':');
        canonical_headers.push_str(v.trim());
        canonical_headers.push('\n');
        signed_names.push(k.as_str());
    }
    let signed_headers = signed_names.join(";");

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_sha256}"
    );
    let scope = format!("{date_stamp}/{region}/s3/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );

    let k_secret = format!("AWS4{secret_access_key}");
    let k_date = hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex_lower(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );
    SigV4Headers {
        amz_date,
        authorization,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// In-memory mock BlobBackend to verify trait decoupling inside Store.
    #[derive(Debug, Default)]
    struct MemoryBlobBackend {
        objects: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl BlobBackend for MemoryBlobBackend {
        fn kind(&self) -> &'static str {
            "memory"
        }

        fn describe(&self) -> String {
            "memory (test)".into()
        }

        fn exists(&self, sha256: &str) -> Result<bool> {
            Ok(self.objects.lock().unwrap().contains_key(sha256))
        }

        fn put_from_temp_file(
            &self,
            sha256: &str,
            temp_path: &Path,
            _size_bytes: u64,
            _content_type: &str,
        ) -> Result<()> {
            let bytes = std::fs::read(temp_path).map_err(|e| Error::Internal(e.to_string()))?;
            let _ = std::fs::remove_file(temp_path);
            self.objects.lock().unwrap().insert(sha256.to_string(), bytes);
            Ok(())
        }

        fn get_bytes(&self, sha256: &str) -> Result<Vec<u8>> {
            self.objects
                .lock()
                .unwrap()
                .get(sha256)
                .cloned()
                .ok_or_else(|| Error::Internal(format!("missing {sha256}")))
        }

        fn open_stream(&self, sha256: &str, range: Option<(u64, u64)>) -> Result<BlobReadStream> {
            let bytes = self.get_bytes(sha256)?;
            let slice = match range {
                Some((s, e)) => {
                    let s = s as usize;
                    let e = (e as usize + 1).min(bytes.len());
                    bytes[s..e].to_vec()
                }
                None => bytes,
            };
            Ok(BlobReadStream::Reader(Box::new(std::io::Cursor::new(slice))))
        }

        fn delete(&self, sha256: &str) -> Result<()> {
            self.objects.lock().unwrap().remove(sha256);
            Ok(())
        }
    }

    #[test]
    fn sigv4_matches_aws_s3_get_object_test_vector() {
        // Official AWS S3 SigV4 GET Object test vector:
        // https://docs.aws.amazon.com/AmazonS3/latest/API/sig-v4-header-based-auth.html
        let now = DateTime::parse_from_rfc3339("2013-05-24T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let sig = sign_s3_v4(
            "GET",
            "/test.txt",
            "",
            "examplebucket.s3.amazonaws.com",
            EMPTY_SHA256,
            &[("range", "bytes=0-9")],
            "us-east-1",
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            None,
            now,
        );
        assert_eq!(sig.amz_date, "20130524T000000Z");
        assert_eq!(
            sig.authorization,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    #[test]
    fn s3_config_debug_redacts_secrets_and_formats_r2_targets() {
        let cfg = S3BlobConfig {
            bucket: "church-blobs".into(),
            endpoint: Some("https://acct123.r2.cloudflarestorage.com".into()),
            region: "auto".into(),
            prefix: "/prod/files/".into(),
            access_key_id: "R2KEYID".into(),
            secret_access_key: "super-secret-key".into(),
            session_token: Some("sess-secret".into()),
            path_style: true,
        };
        let debug_s = format!("{cfg:?}");
        assert!(!debug_s.contains("super-secret-key"));
        assert!(!debug_s.contains("sess-secret"));
        assert!(debug_s.contains("[redacted]"));

        let backend = S3BlobBackend::new(cfg).unwrap();
        let sha = "a".repeat(64);
        let key = backend.object_key(&sha).unwrap();
        assert_eq!(key, format!("prod/files/aa/{sha}"));
        let (full_url, canonical_uri, host) = backend.object_target(&key).unwrap();
        assert_eq!(host, "acct123.r2.cloudflarestorage.com");
        assert_eq!(canonical_uri, format!("/church-blobs/prod/files/aa/{sha}"));
        assert_eq!(
            full_url,
            format!("https://acct123.r2.cloudflarestorage.com/church-blobs/prod/files/aa/{sha}")
        );
        let desc = backend.describe();
        assert!(desc.contains("s3://church-blobs/prod/files"));
        assert!(!desc.contains("super-secret-key"));
    }

    #[test]
    fn store_works_with_custom_blob_backend_and_range_reads() {
        let mem = Arc::new(MemoryBlobBackend::default());
        let store = crate::Store::open_in_memory_with_blob_backend(mem.clone()).unwrap();
        assert_eq!(store.blob_backend().kind(), "memory");

        let b1 = store
            .put_blob(b"0123456789abcdef", "text/plain", "household", "apps/test")
            .unwrap();
        assert!(mem.exists(&b1.sha256).unwrap());
        assert_eq!(store.read_blob(&b1.id).unwrap().1, b"0123456789abcdef");

        // Range streaming through BlobBackend::open_stream
        let stream = store.open_blob_stream(&b1.sha256, Some((4, 9))).unwrap();
        let BlobReadStream::Reader(mut r) = stream else {
            panic!("expected Reader stream for memory backend");
        };
        let mut partial = Vec::new();
        r.read_to_end(&mut partial).unwrap();
        assert_eq!(partial, b"456789");

        // Deduplication with second owner keeps object until all rows are deleted
        let b2 = store
            .put_blob(
                b"0123456789abcdef",
                "text/plain",
                "superusers/admin",
                "apps/test",
            )
            .unwrap();
        assert_ne!(b1.id, b2.id);
        store.delete_blob(&b1.id).unwrap();
        assert!(mem.exists(&b1.sha256).unwrap());
        store.delete_blob(&b2.id).unwrap();
        assert!(!mem.exists(&b1.sha256).unwrap());
    }

    #[test]
    fn remote_blob_backend_backup_and_restore_round_trip() {
        let src_mem = Arc::new(MemoryBlobBackend::default());
        let src = crate::Store::open_in_memory_with_blob_backend(src_mem.clone()).unwrap();
        let recovery_key = src.create_recovery_key().unwrap();
        let blob = src
            .put_blob(
                b"church-directory-photo-bytes",
                "image/png",
                "household",
                "users/u1",
            )
            .unwrap();
        assert!(src_mem.exists(&blob.sha256).unwrap());

        let tmp_dir = std::env::temp_dir().join(format!("hs-blob-bk-{}", crate::ids::random(8)));
        std::fs::create_dir_all(&tmp_dir).unwrap();

        // Format 1 portable backup + Format 2 deduplicated repo backup
        let mut f1_buf = Vec::new();
        let info = src.write_backup(&mut f1_buf).unwrap();
        assert_eq!(info.files, 1);

        let repo_dir = tmp_dir.join("repo");
        let r1 = src
            .write_repo_backup(
                &repo_dir,
                "snap1.hsbackup",
                crate::backup::BackupBlobMode::Deduplicated,
            )
            .unwrap();
        assert_eq!(r1.new_blobs, 1);
        assert_eq!(r1.reused_blobs, 0);

        // Second repo backup reuses blob without re-fetching from remote backend
        let r2 = src
            .write_repo_backup(
                &repo_dir,
                "snap2.hsbackup",
                crate::backup::BackupBlobMode::Deduplicated,
            )
            .unwrap();
        assert_eq!(r2.new_blobs, 0);
        assert_eq!(r2.reused_blobs, 1);

        // Restore into a brand-new Store backed by an empty remote BlobBackend
        let dst_mem = Arc::new(MemoryBlobBackend::default());
        let dst = crate::Store::open_in_memory_with_blob_backend(dst_mem.clone()).unwrap();
        dst.restore_backup(&mut std::io::Cursor::new(&f1_buf), &recovery_key)
            .unwrap();
        assert!(dst_mem.exists(&blob.sha256).unwrap());
        assert_eq!(
            dst.read_blob(&blob.id).unwrap().1,
            b"church-directory-photo-bytes"
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}

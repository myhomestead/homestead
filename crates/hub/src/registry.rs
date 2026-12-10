//! GitHub App Registry client, `.tar.gz` archive verifier, TTL cache, and HTTP API.
//!
//! | Method | Route | Who |
//! | --- | --- | --- |
//! | List catalog | `GET /v1/registry` | admins |
//! | Preview install | `POST /v1/registry/{id}:preview` | admins |
//! | Install verified bundle | `POST /v1/registry/{id}:install` | admins |
//! | Registry repos | `GET/PATCH /v1/homestead/registry-settings` | admins |

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use flate2::read::GzDecoder;
use homestead_core::app::{Files, Manifest, MAX_BUNDLE_BYTES};
use homestead_core::bindings::{suggest_overlaps, CollectionResolution};
use homestead_core::registry::{
    builtin_example_files, builtin_index, is_newer_version, matching_advisory, validate_entry,
    validate_github_repo, validate_rel_path, Advisory, RegistryEntry, RegistryIndex,
    DEFAULT_REGISTRY_REPO,
};
use homestead_core::{steward, Error};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

/// How long a fetched remote registry catalog stays cached in memory.
const CACHE_TTL: Duration = Duration::from_secs(15 * 60);

/// HTTP timeout for fetching registry indexes and pinned GitHub archives.
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum compressed archive download size (50 MB).
const MAX_ARCHIVE_DOWNLOAD_BYTES: usize = MAX_BUNDLE_BYTES;

/// Maximum uncompressed tar stream bytes before aborting to prevent decompression bombs.
const MAX_TAR_STREAM_BYTES: u64 = (MAX_BUNDLE_BYTES as u64) + (16 * 1024 * 1024);

/// Tooling/agent metadata files skipped when unpacking a repository folder into a bundle,
/// matching `homestead-cli`'s `read_bundle`.
const SKIP_BUNDLE_NAMES: &[&str] = &[
    ".git",
    "node_modules",
    ".homestead-dev.json",
    ".DS_Store",
    "AGENTS.md",
    "CLAUDE.md",
    ".claude",
    ".mcp.json",
    "tsconfig.json",
];

#[derive(Debug, Clone)]
pub(crate) struct CatalogEntry {
    pub entry: RegistryEntry,
    pub registry_source: String,
}

#[derive(Debug, Clone)]
pub(crate) struct MergedCatalog {
    pub apps: Vec<CatalogEntry>,
    pub advisories: Vec<Advisory>,
    pub offline: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedRegistry {
    fetched_at: Instant,
    sources: Vec<String>,
    catalog: MergedCatalog,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RegistrySettingsPayload {
    sources: Vec<String>,
}

/// Reads the configured GitHub registry repositories from SQLite `settings`.
pub fn configured_sources(hub: &Hub) -> Result<Vec<String>, Error> {
    match hub.store.setting("registry_sources")? {
        None => Ok(vec![DEFAULT_REGISTRY_REPO.to_string()]),
        Some(raw) => {
            let parsed: Vec<String> = serde_json::from_str(&raw)
                .map_err(|_| Error::Internal("saved registry_sources setting is corrupt".into()))?;
            Ok(parsed)
        }
    }
}

fn api_base_override(hub: &Hub) -> Result<Option<String>, Error> {
    Ok(hub
        .store
        .setting("registry_api_base")?
        .map(|s| s.trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty()))
}

fn index_url(repo: &str, base_override: Option<&str>) -> String {
    match base_override {
        Some(base) => format!("{base}/raw/{repo}/main/registry/index.json"),
        None => format!("https://raw.githubusercontent.com/{repo}/main/registry/index.json"),
    }
}

fn archive_url(repo: &str, commit: &str, base_override: Option<&str>) -> String {
    match base_override {
        Some(base) => format!("{base}/archive/{repo}/{commit}.tar.gz"),
        None => format!("https://codeload.github.com/{repo}/tar.gz/{commit}"),
    }
}

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(HTTP_TIMEOUT)
        .build()
}

fn fetch_remote_index(url: &str) -> Result<RegistryIndex, String> {
    let agent = http_agent();
    let res = agent
        .get(url)
        .set("user-agent", "homestead-hub")
        .call()
        .map_err(|e| format!("fetch {url}: {e}"))?;
    let mut body = Vec::new();
    res.into_reader()
        .take(8 * 1024 * 1024)
        .read_to_end(&mut body)
        .map_err(|e| format!("read {url}: {e}"))?;
    serde_json::from_slice(&body).map_err(|e| format!("parse {url}: {e}"))
}

fn fetch_remote_bytes(url: &str) -> Result<Vec<u8>, Error> {
    let agent = http_agent();
    let res = agent
        .get(url)
        .set("user-agent", "homestead-hub")
        .call()
        .map_err(|e| Error::invalid(format!("couldn't download app bundle from {url}: {e}")))?;
    let mut buf = Vec::new();
    let limit = (MAX_ARCHIVE_DOWNLOAD_BYTES as u64) + 1;
    res.into_reader()
        .take(limit)
        .read_to_end(&mut buf)
        .map_err(|e| Error::invalid(format!("couldn't read app bundle from {url}: {e}")))?;
    if buf.len() > MAX_ARCHIVE_DOWNLOAD_BYTES {
        return Err(Error::invalid(
            "downloaded app archive exceeds the 50 MB size limit",
        ));
    }
    Ok(buf)
}

fn merge_indexes(fetched: Vec<(String, RegistryIndex)>) -> MergedCatalog {
    let mut apps = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut advisories = Vec::new();
    for (repo, idx) in fetched {
        for entry in idx.apps {
            if validate_entry(&entry).is_err() {
                continue;
            }
            if seen_ids.insert(entry.id.clone()) {
                apps.push(CatalogEntry {
                    entry,
                    registry_source: repo.clone(),
                });
            }
        }
        advisories.extend(idx.advisories);
    }
    apps.sort_by(|a, b| a.entry.id.cmp(&b.entry.id));
    MergedCatalog {
        apps,
        advisories,
        offline: false,
    }
}

fn offline_fallback_catalog() -> MergedCatalog {
    let idx = builtin_index();
    let apps = idx
        .apps
        .into_iter()
        .map(|entry| CatalogEntry {
            entry,
            registry_source: DEFAULT_REGISTRY_REPO.to_string(),
        })
        .collect();
    MergedCatalog {
        apps,
        advisories: idx.advisories,
        offline: true,
    }
}

pub(crate) async fn load_catalog(hub: &Hub) -> Result<(Vec<String>, MergedCatalog), ApiError> {
    let sources = configured_sources(hub)?;
    let base_override = api_base_override(hub)?;

    if sources.is_empty() {
        return Ok((
            sources,
            MergedCatalog {
                apps: Vec::new(),
                advisories: Vec::new(),
                offline: false,
            },
        ));
    }

    {
        let guard = hub.registry_cache.lock().expect("registry cache lock");
        if let Some(cached) = guard.as_ref() {
            if cached.fetched_at.elapsed() < CACHE_TTL && cached.sources == sources {
                return Ok((sources, cached.catalog.clone()));
            }
        }
    }

    let sources_clone = sources.clone();
    let base_clone = base_override.clone();
    let catalog = tokio::task::spawn_blocking(move || {
        let mut fetched = Vec::new();
        for repo in &sources_clone {
            let url = index_url(repo, base_clone.as_deref());
            if let Ok(idx) = fetch_remote_index(&url) {
                fetched.push((repo.clone(), idx));
            }
        }
        if fetched.is_empty() {
            offline_fallback_catalog()
        } else {
            merge_indexes(fetched)
        }
    })
    .await
    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;

    if !catalog.offline {
        let mut guard = hub.registry_cache.lock().expect("registry cache lock");
        *guard = Some(CachedRegistry {
            fetched_at: Instant::now(),
            sources: sources.clone(),
            catalog: catalog.clone(),
        });
    }

    Ok((sources, catalog))
}

/// Validates and normalizes an archive entry path, rejecting traversal, absolute paths,
/// Windows drive prefixes, backslashes, and NUL bytes.
fn validate_tar_path(raw: &str) -> Result<String, Error> {
    if raw.is_empty() || raw.contains('\0') || raw.contains('\\') {
        return Err(Error::invalid(format!(
            "archive contains unsafe path \"{raw}\""
        )));
    }
    if raw.starts_with('/') {
        return Err(Error::invalid(format!(
            "archive contains absolute path \"{raw}\""
        )));
    }
    // Strip leading `./` prefixes, then inspect every segment.
    let mut rest = raw;
    while let Some(stripped) = rest.strip_prefix("./") {
        rest = stripped;
    }
    let rest = rest.trim_end_matches('/');
    if rest.is_empty() || rest == "." {
        return Ok(String::new());
    }
    let mut clean = Vec::new();
    for (idx, seg) in rest.split('/').enumerate() {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(Error::invalid(format!(
                "archive contains path traversal \"{raw}\""
            )));
        }
        if idx == 0 && seg.contains(':') {
            return Err(Error::invalid(format!(
                "archive contains Windows drive prefix \"{raw}\""
            )));
        }
        clean.push(seg);
    }
    Ok(clean.join("/"))
}

fn parse_tar_octal_or_base256(field: &[u8]) -> Result<u64, Error> {
    if field.first().is_some_and(|&b| b & 0x80 != 0) {
        // GNU base-256 big-endian positive integer (MSB marker stripped).
        let mut val: u64 = u64::from(field[0] & 0x7f);
        for &b in &field[1..] {
            val = val
                .checked_shl(8)
                .and_then(|v| v.checked_add(u64::from(b)))
                .ok_or_else(|| Error::invalid("archive entry size overflow"))?;
        }
        return Ok(val);
    }
    let text = std::str::from_utf8(field)
        .map_err(|_| Error::invalid("archive header contains non-UTF-8 numeric field"))?
        .trim_matches(|c: char| c == '\0' || c == ' ');
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(text, 8)
        .map_err(|_| Error::invalid(format!("archive header has invalid octal field \"{text}\"")))
}

fn verify_tar_checksum(header: &[u8; 512]) -> Result<(), Error> {
    let expected = parse_tar_octal_or_base256(&header[148..156])?;
    let mut sum: u64 = 0;
    for (i, &b) in header.iter().enumerate() {
        if (148..156).contains(&i) {
            sum += u64::from(b' ');
        } else {
            sum += u64::from(b);
        }
    }
    if sum != expected {
        return Err(Error::invalid("archive header checksum mismatch"));
    }
    Ok(())
}

fn tar_cstr(bytes: &[u8]) -> Result<String, Error> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end])
        .map(str::to_string)
        .map_err(|_| Error::invalid("archive contains non-UTF-8 path"))
}

fn parse_pax_records(data: &[u8]) -> Result<(Option<String>, Option<u64>), Error> {
    let mut path = None;
    let mut size = None;
    let mut pos = 0;
    while pos < data.len() {
        let Some(sp) = data[pos..].iter().position(|&b| b == b' ') else {
            break;
        };
        let Some(len_end) = pos.checked_add(sp) else {
            return Err(Error::invalid("PAX extended header length overflow"));
        };
        let len_str = std::str::from_utf8(&data[pos..len_end])
            .map_err(|_| Error::invalid("invalid PAX header length"))?;
        let rec_len: usize = len_str
            .parse()
            .map_err(|_| Error::invalid("invalid PAX header length"))?;
        let Some(rec_end) = pos.checked_add(rec_len) else {
            return Err(Error::invalid("PAX extended header length overflow"));
        };
        let Some(body_start) = len_end.checked_add(1) else {
            return Err(Error::invalid("PAX extended header length overflow"));
        };
        if rec_len == 0 || rec_end > data.len() || body_start > rec_end {
            return Err(Error::invalid("invalid PAX extended header length"));
        }
        let rec = &data[body_start..rec_end];
        let rec = rec.strip_suffix(b"\n").unwrap_or(rec);
        if let Some(eq) = rec.iter().position(|&b| b == b'=') {
            let key = &rec[..eq];
            let val = &rec[eq + 1..];
            if key == b"path" {
                path = Some(
                    std::str::from_utf8(val)
                        .map_err(|_| Error::invalid("non-UTF-8 PAX path"))?
                        .to_string(),
                );
            } else if key == b"size" {
                let s = std::str::from_utf8(val)
                    .map_err(|_| Error::invalid("non-UTF-8 PAX size"))?;
                size = Some(
                    s.parse::<u64>()
                        .map_err(|_| Error::invalid("invalid PAX size"))?,
                );
            }
        }
        pos = rec_end;
    }
    Ok((path, size))
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<bool, Error> {
    let mut read_total = 0;
    while read_total < buf.len() {
        let n = reader
            .read(&mut buf[read_total..])
            .map_err(|e| Error::invalid(format!("corrupt gzip/tar archive: {e}")))?;
        if n == 0 {
            if read_total == 0 {
                return Ok(false);
            }
            return Err(Error::invalid("truncated tar archive"));
        }
        read_total += n;
    }
    Ok(true)
}

fn skip_padding<R: Read>(reader: &mut R, size: u64) -> Result<(), Error> {
    let rem = (size % 512) as usize;
    if rem != 0 {
        let mut pad = [0u8; 512];
        let pad_len = 512 - rem;
        if !read_exact_or_eof(reader, &mut pad[..pad_len])? {
            return Err(Error::invalid("truncated tar padding"));
        }
    }
    Ok(())
}

/// Safely unpacks a GitHub `.tar.gz` archive into bundle [`Files`], stripping the
/// single top-level `{repo}-{commit}/` directory prefix and scoping to `rel_path`.
///
/// Security guards:
/// - Rejects path traversal (`..`), absolute paths, backslashes, Windows drive prefixes.
/// - Rejects symlinks, hardlinks, device nodes, and FIFOs (accepts only regular files & dirs).
/// - Enforces [`MAX_BUNDLE_BYTES`] (50 MB) during streaming decompression to stop gzip bombs.
pub fn extract_github_tarball(gz_bytes: &[u8], rel_path: &str) -> Result<Files, Error> {
    validate_rel_path(rel_path)?;

    let gz = GzDecoder::new(gz_bytes);
    let mut stream = gz.take(MAX_TAR_STREAM_BYTES + 1);
    let mut header = [0u8; 512];
    let mut raw_entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total_file_bytes: usize = 0;
    let mut pending_pax_path: Option<String> = None;
    let mut pending_pax_size: Option<u64> = None;
    let mut pending_gnu_longname: Option<String> = None;

    while read_exact_or_eof(&mut stream, &mut header)? {
        if stream.limit() == 0 {
            return Err(Error::invalid(
                "archive exceeds the maximum decompressed size limit",
            ));
        }
        if header.iter().all(|&b| b == 0) {
            break;
        }
        verify_tar_checksum(&header)?;

        let typeflag = header[156];
        let header_size = parse_tar_octal_or_base256(&header[124..136])?;
        let size = pending_pax_size.take().unwrap_or(header_size);

        let name = tar_cstr(&header[0..100])?;
        let prefix = tar_cstr(&header[345..500])?;
        let base_path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };

        match typeflag {
            b'g' => {
                // PAX global extended header (GitHub emits pax_global_header).
                if size > 1024 * 1024 {
                    return Err(Error::invalid("PAX global header is too large"));
                }
                let mut skip_buf = vec![0u8; size as usize];
                if !skip_buf.is_empty() && !read_exact_or_eof(&mut stream, &mut skip_buf)? {
                    return Err(Error::invalid("truncated PAX global header"));
                }
                skip_padding(&mut stream, size)?;
                continue;
            }
            b'x' => {
                // PAX per-file extended header.
                if size > 1024 * 1024 {
                    return Err(Error::invalid("PAX extended header is too large"));
                }
                let mut pax_buf = vec![0u8; size as usize];
                if !pax_buf.is_empty() && !read_exact_or_eof(&mut stream, &mut pax_buf)? {
                    return Err(Error::invalid("truncated PAX extended header"));
                }
                skip_padding(&mut stream, size)?;
                let (p, s) = parse_pax_records(&pax_buf)?;
                pending_pax_path = p;
                pending_pax_size = s;
                continue;
            }
            b'L' => {
                // GNU LongName extension.
                if size > 64 * 1024 {
                    return Err(Error::invalid("GNU long filename header is too large"));
                }
                let mut name_buf = vec![0u8; size as usize];
                if !name_buf.is_empty() && !read_exact_or_eof(&mut stream, &mut name_buf)? {
                    return Err(Error::invalid("truncated GNU long filename"));
                }
                skip_padding(&mut stream, size)?;
                pending_gnu_longname = Some(tar_cstr(&name_buf)?);
                continue;
            }
            b'5' => {
                // Directory entry: validate path safety and advance.
                let full_path = pending_pax_path
                    .take()
                    .or_else(|| pending_gnu_longname.take())
                    .unwrap_or(base_path);
                validate_tar_path(&full_path)?;
                if size > 0 {
                    let mut discard = vec![0u8; size.min(64 * 1024) as usize];
                    let mut left = size;
                    while left > 0 {
                        let chunk = left.min(discard.len() as u64) as usize;
                        if !read_exact_or_eof(&mut stream, &mut discard[..chunk])? {
                            return Err(Error::invalid("truncated directory entry"));
                        }
                        left -= chunk as u64;
                    }
                    skip_padding(&mut stream, size)?;
                }
                continue;
            }
            b'0' | 0 => {
                // Regular file.
                let full_path = pending_pax_path
                    .take()
                    .or_else(|| pending_gnu_longname.take())
                    .unwrap_or(base_path);
                let clean_path = validate_tar_path(&full_path)?;
                if clean_path.is_empty() {
                    return Err(Error::invalid("archive contains a file with an empty path"));
                }
                let size_usize = usize::try_from(size)
                    .map_err(|_| Error::invalid("archive exceeds the 50 MB bundle limit"))?;
                total_file_bytes = total_file_bytes
                    .checked_add(size_usize)
                    .ok_or_else(|| Error::invalid("archive exceeds the 50 MB bundle limit"))?;
                if total_file_bytes > MAX_BUNDLE_BYTES {
                    return Err(Error::invalid("archive exceeds the 50 MB bundle limit"));
                }
                let mut content = vec![0u8; size_usize];
                if !content.is_empty() && !read_exact_or_eof(&mut stream, &mut content)? {
                    return Err(Error::invalid("truncated file in tar archive"));
                }
                skip_padding(&mut stream, size)?;
                raw_entries.push((clean_path, content));
            }
            b'1' | b'2' => {
                return Err(Error::invalid(
                    "archive contains a symlink or hardlink, which is not allowed",
                ));
            }
            b'3' | b'4' | b'6' => {
                return Err(Error::invalid(
                    "archive contains a device or FIFO entry, which is not allowed",
                ));
            }
            other => {
                return Err(Error::invalid(format!(
                    "archive contains unsupported tar entry type '{}'",
                    other as char
                )));
            }
        }
    }

    if raw_entries.is_empty() {
        return Err(Error::invalid("archive contains no files"));
    }

    // Strip GitHub's single top-level `{repo}-{commit}/` directory prefix when every
    // entry resides under the same single root directory.
    let shared_root = raw_entries
        .first()
        .and_then(|(p, _)| p.split_once('/').map(|(r, _)| r.to_string()))
        .filter(|root| {
            raw_entries
                .iter()
                .all(|(p, _)| p.starts_with(&format!("{root}/")))
        });

    let scope_prefix = if rel_path == "." {
        None
    } else {
        Some(format!("{rel_path}/"))
    };

    let mut files = Files::new();
    let mut bundle_bytes: usize = 0;

    for (path, content) in raw_entries {
        let stripped = match &shared_root {
            Some(root) => path
                .strip_prefix(&format!("{root}/"))
                .unwrap_or(&path)
                .to_string(),
            None => path,
        };
        let scoped = match &scope_prefix {
            Some(prefix) => match stripped.strip_prefix(prefix) {
                Some(rest) if !rest.is_empty() => rest.to_string(),
                _ => continue,
            },
            None => stripped,
        };
        if scoped
            .split('/')
            .any(|seg| SKIP_BUNDLE_NAMES.contains(&seg) || seg.starts_with('.'))
        {
            continue;
        }
        bundle_bytes = bundle_bytes
            .checked_add(content.len())
            .ok_or_else(|| Error::invalid("bundles can be at most 50 MB"))?;
        if bundle_bytes > MAX_BUNDLE_BYTES {
            return Err(Error::invalid("bundles can be at most 50 MB"));
        }
        files.insert(scoped, content);
    }

    if files.is_empty() {
        return Err(Error::invalid(format!(
            "no bundle files found under \"{rel_path}\" in archive"
        )));
    }
    Ok(files)
}

async fn load_verified_entry_files(
    hub: &Hub,
    id: &str,
) -> Result<(RegistryEntry, Files), ApiError> {
    let (_sources, catalog) = load_catalog(hub).await?;
    let entry = catalog
        .apps
        .into_iter()
        .find(|c| c.entry.id == id)
        .map(|c| c.entry)
        .ok_or_else(|| ApiError(Error::NotFound(format!("no registry app named \"{id}\""))))?;

    if entry.kind == "native" {
        return Err(ApiError(Error::invalid(
            "phone apps are installed from their app store or homepage, not bundled into your Homestead",
        )));
    }
    validate_entry(&entry)?;

    let source = entry
        .source
        .as_ref()
        .ok_or_else(|| ApiError(Error::invalid("registry entry is missing source")))?;
    let expected_sha = entry
        .bundle_sha256
        .as_deref()
        .ok_or_else(|| ApiError(Error::invalid("registry entry is missing bundle_sha256")))?;

    let files = if let Some(ref commit) = source.commit {
        let base_override = api_base_override(hub)?;
        let url = archive_url(&source.github, commit, base_override.as_deref());
        let rel_path = source.path.clone();
        tokio::task::spawn_blocking(move || {
            let bytes = fetch_remote_bytes(&url)?;
            extract_github_tarball(&bytes, &rel_path)
        })
        .await
        .map_err(|e| ApiError(Error::Internal(e.to_string())))??
    } else if source.github == DEFAULT_REGISTRY_REPO {
        if entry.kind == "source" {
            let source_id = source.path.strip_prefix("sources/").ok_or_else(|| {
                ApiError(Error::invalid(format!(
                    "in-repo source \"{}\" must reference sources/<id>",
                    entry.id
                )))
            })?;
            homestead_core::examples::source_example_files(source_id).ok_or_else(|| {
                ApiError(Error::NotFound(format!(
                    "built-in source \"{source_id}\" not found"
                )))
            })?
        } else {
            let example_id = source.path.strip_prefix("examples/").ok_or_else(|| {
                ApiError(Error::invalid(format!(
                    "in-repo bundle \"{}\" must reference examples/<id>",
                    entry.id
                )))
            })?;
            builtin_example_files(example_id).ok_or_else(|| {
                ApiError(Error::NotFound(format!(
                    "built-in example \"{example_id}\" not found"
                )))
            })?
        }
    } else {
        return Err(ApiError(Error::invalid(format!(
            "external bundle \"{}\" is missing a pinned 40-character commit SHA",
            entry.id
        ))));
    };

    let actual_sha = steward::bundle_sha256(&files);
    if actual_sha != expected_sha {
        return Err(ApiError(Error::invalid(format!(
            "bundle_sha256 mismatch for \"{}\": expected {expected_sha}, got {actual_sha}",
            entry.id
        ))));
    }

    Ok((entry, files))
}

pub(crate) async fn load_verified_bundle(
    hub: &Hub,
    id: &str,
) -> Result<(RegistryEntry, Files, Manifest), ApiError> {
    let (entry, files) = load_verified_entry_files(hub, id).await?;
    if entry.kind == "source" {
        return Err(ApiError(Error::invalid(format!(
            "\"{id}\" is a source plugin, not an app bundle"
        ))));
    }
    let manifest_bytes = files
        .get("manifest.json")
        .ok_or_else(|| ApiError(Error::invalid("the bundle needs a manifest.json")))?;
    let manifest = Manifest::parse(manifest_bytes)?;
    manifest.validate(&files)?;
    steward::validate_registry_policy(&manifest)?;
    if manifest.id != entry.id {
        return Err(ApiError(Error::invalid(format!(
            "bundle manifest id \"{}\" doesn't match registry id \"{}\"",
            manifest.id, entry.id
        ))));
    }

    Ok((entry, files, manifest))
}

/// `GET /v1/registry`: returns the merged catalog annotated with installed version,
/// `update_available`, and matching `advisory`. Admins only.
pub async fn list(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let (sources, catalog) = load_catalog(&hub).await?;
    let installed: HashMap<String, String> = hub
        .store
        .apps()?
        .into_iter()
        .filter_map(|a| a.version.map(|v| (a.id, v)))
        .collect();
    let installed_sources: HashMap<String, String> = hub
        .store
        .list_sources()?
        .into_iter()
        .map(|s| (s.id, s.version))
        .collect();

    let mut apps_json = Vec::with_capacity(catalog.apps.len());
    for item in &catalog.apps {
        let entry = &item.entry;
        let installed_version = if entry.kind == "source" {
            installed_sources.get(&entry.id).cloned()
        } else {
            installed.get(&entry.id).cloned()
        };
        let update_available = match (&installed_version, &entry.version) {
            (Some(inst), Some(avail)) => is_newer_version(inst, avail),
            _ => false,
        };
        let check_ver = installed_version
            .as_deref()
            .or(entry.version.as_deref());
        let advisory = matching_advisory(&catalog.advisories, &entry.id, check_ver).cloned();

        let mut val =
            serde_json::to_value(entry).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        if let Some(obj) = val.as_object_mut() {
            obj.insert(
                "registry_source".into(),
                Value::String(item.registry_source.clone()),
            );
            obj.insert(
                "installed_version".into(),
                installed_version.map(Value::String).unwrap_or(Value::Null),
            );
            obj.insert("update_available".into(), Value::Bool(update_available));
            obj.insert(
                "advisory".into(),
                match advisory {
                    Some(a) => serde_json::to_value(a)
                        .map_err(|e| ApiError(Error::Internal(e.to_string())))?,
                    None => Value::Null,
                },
            );
        }
        apps_json.push(val);
    }

    ok_json(json!({
        "apps": apps_json,
        "advisories": catalog.advisories,
        "sources": sources,
        "offline": catalog.offline,
    }))
}

/// `POST /v1/registry/{id}:preview` and `POST /v1/registry/{id}:install` (admins only).
pub async fn method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let Some((id, action)) = id_method.split_once(':') else {
        return Err(ApiError(Error::NotFound(format!(
            "no method at registry/{id_method}"
        ))));
    };
    match action {
        "preview" => {
            let (entry, files) = load_verified_entry_files(&hub, id).await?;
            if entry.kind == "source" {
                let preview = hub.store.preview_source_install(&files)?;
                if preview.id != entry.id {
                    return Err(ApiError(Error::invalid(format!(
                        "source manifest id \"{}\" doesn't match registry id \"{}\"",
                        preview.id, entry.id
                    ))));
                }
                let mut val = serde_json::to_value(&preview)
                    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "registry_entry".into(),
                        json!({
                            "id": entry.id,
                            "kind": entry.kind,
                            "author": entry.author,
                            "category": entry.category,
                            "source": entry.source,
                            "bundle_sha256": entry.bundle_sha256,
                            "homepage": entry.homepage,
                        }),
                    );
                }
                return ok_json(val);
            }
            let manifest_bytes = files
                .get("manifest.json")
                .ok_or_else(|| ApiError(Error::invalid("the bundle needs a manifest.json")))?;
            let manifest = Manifest::parse(manifest_bytes)?;
            manifest.validate(&files)?;
            steward::validate_registry_policy(&manifest)?;
            if manifest.id != entry.id {
                return Err(ApiError(Error::invalid(format!(
                    "bundle manifest id \"{}\" doesn't match registry id \"{}\"",
                    manifest.id, entry.id
                ))));
            }
            let preview = hub.store.preview_install(&files)?;
            let existing_bound: HashSet<&str> = preview
                .collections
                .iter()
                .filter(|c| c.status == "existing")
                .map(|c| c.name.as_str())
                .collect();
            let candidate_declared: Vec<_> = manifest
                .collections
                .iter()
                .filter(|c| !existing_bound.contains(c.name.as_str()))
                .cloned()
                .collect();
            let overlaps = suggest_overlaps(&hub.store, &manifest.id, &candidate_declared)?;
            let mut val = serde_json::to_value(&preview)
                .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "overlap_suggestions".into(),
                    serde_json::to_value(&overlaps)
                        .map_err(|e| ApiError(Error::Internal(e.to_string())))?,
                );
                obj.insert(
                    "registry_entry".into(),
                    json!({
                        "id": entry.id,
                        "author": entry.author,
                        "category": entry.category,
                        "source": entry.source,
                        "bundle_sha256": entry.bundle_sha256,
                        "homepage": entry.homepage,
                    }),
                );
            }
            ok_json(val)
        }
        "install" => {
            let (entry, files) = load_verified_entry_files(&hub, id).await?;
            if entry.kind == "source" {
                let installed = hub.store.install_source(&files, &who.path())?;
                hub.store.log_auth(
                    &who.path(),
                    "source.install",
                    &format!("{}@{}", installed.path, installed.version),
                )?;
                return ok_json(installed);
            }
            let manifest_bytes = files
                .get("manifest.json")
                .ok_or_else(|| ApiError(Error::invalid("the bundle needs a manifest.json")))?;
            let manifest = Manifest::parse(manifest_bytes)?;
            manifest.validate(&files)?;
            steward::validate_registry_policy(&manifest)?;
            if manifest.id != entry.id {
                return Err(ApiError(Error::invalid(format!(
                    "bundle manifest id \"{}\" doesn't match registry id \"{}\"",
                    manifest.id, entry.id
                ))));
            }
            let parsed = crate::parse_json(&body)?;
            let resolutions: HashMap<String, CollectionResolution> =
                match parsed.get("collection_resolutions") {
                    None | Some(Value::Null) => HashMap::new(),
                    Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
                        ApiError(Error::invalid(format!(
                            "collection_resolutions isn't valid: {e}"
                        )))
                    })?,
                };
            let app = hub
                .store
                .install_app_with_resolutions(&files, &who.path(), &resolutions)?;
            crate::pages::refresh_app_ide_files(&hub, &app.id);
            hub.front_door.names_changed.notify_one();
            hub.store.log_auth(
                &who.path(),
                "app.install",
                &format!("{}@{}", app.path, app.version.clone().unwrap_or_default()),
            )?;
            ok_json(app)
        }
        _ => Err(ApiError(Error::NotFound(format!(
            "no method at registry/{id_method}"
        )))),
    }
}

/// `GET /v1/homestead/registry-settings` (admins only).
pub async fn get_settings(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let sources = configured_sources(&hub)?;
    ok_json(json!({ "sources": sources }))
}

/// `PATCH /v1/homestead/registry-settings` (admins only).
pub async fn set_settings(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let val = crate::parse_json(&body)?;
    let payload: RegistrySettingsPayload = serde_json::from_value(val).map_err(|_| {
        ApiError(Error::invalid(
            "sources must be a list of GitHub owner/repo strings",
        ))
    })?;
    let mut cleaned = Vec::new();
    let mut seen = HashSet::new();
    for raw in payload.sources {
        let trimmed = raw.trim().to_string();
        validate_github_repo(&trimmed)?;
        if seen.insert(trimmed.clone()) {
            cleaned.push(trimmed);
        }
    }
    let json_text =
        serde_json::to_string(&cleaned).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    hub.store.put_setting("registry_sources", &json_text)?;
    *hub.registry_cache.lock().expect("registry cache lock") = None;
    hub.store
        .log_auth(&who.path(), "registry.update_sources", &cleaned.join(","))?;
    ok_json(json!({ "sources": cleaned }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    /// Writes a minimal USTAR tar entry with optional custom typeflag into `out`.
    fn push_tar_entry(out: &mut Vec<u8>, path: &str, typeflag: u8, data: &[u8]) {
        let mut header = [0u8; 512];
        let path_bytes = path.as_bytes();
        assert!(path_bytes.len() <= 100);
        header[..path_bytes.len()].copy_from_slice(path_bytes);
        // mode
        header[100..108].copy_from_slice(b"0000644\0");
        // uid / gid
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        // size in octal
        let size_oct = format!("{:011o}\0", data.len());
        header[124..136].copy_from_slice(size_oct.as_bytes());
        // mtime
        header[136..148].copy_from_slice(b"00000000000\0");
        // checksum placeholder (spaces)
        header[148..156].copy_from_slice(b"        ");
        // typeflag
        header[156] = typeflag;
        // ustar magic & version
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        let cksum = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(cksum.as_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            out.extend(std::iter::repeat_n(0u8, 512 - rem));
        }
    }

    fn gzip_tar(entries: &[(&str, u8, &[u8])]) -> Vec<u8> {
        let mut tar = Vec::new();
        for &(path, tf, data) in entries {
            push_tar_entry(&mut tar, path, tf, data);
        }
        tar.extend(std::iter::repeat_n(0u8, 1024));
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&tar).unwrap();
        enc.finish().unwrap()
    }

    #[test]
    fn parses_index_and_compares_versions() {
        let json = r#"{
            "apps": [
                {
                    "id": "family-recipes",
                    "kind": "bundle",
                    "display_name": "Family Recipes",
                    "summary": "Collect family recipes.",
                    "author": "alice",
                    "category": "kitchen",
                    "tags": ["recipes"],
                    "version": "1.2.0",
                    "source": {
                        "github": "alice/homestead-recipes",
                        "commit": "9c3f1a8e4b2d0194f7a6c5e3b1d2a4f8c9e0b1a2",
                        "path": "."
                    },
                    "bundle_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "permissions": ["recipes:write"],
                    "collections": ["recipes"]
                }
            ],
            "advisories": [
                {
                    "app_id": "family-recipes",
                    "versions": ["<1.2.0"],
                    "severity": "warning",
                    "summary": "Fixes duplicate recipe saves."
                }
            ]
        }"#;
        let idx: RegistryIndex = serde_json::from_str(json).unwrap();
        assert_eq!(idx.apps.len(), 1);
        assert!(validate_entry(&idx.apps[0]).is_ok());

        assert!(is_newer_version("1.0.0", "1.0.1"));
        assert!(is_newer_version("1.2.0", "1.10.0"));
        assert!(is_newer_version("1.0.0-alpha.1", "1.0.0"));
        assert!(!is_newer_version("1.2.0", "1.2.0"));
        assert!(!is_newer_version("2.0.0", "1.9.9"));
    }

    #[test]
    fn matches_advisories_by_exact_range_and_wildcard() {
        let adv_range = Advisory {
            app_id: "recipes".into(),
            versions: vec!["<1.2.0".into()],
            version: None,
            severity: "high".into(),
            summary: "Upgrade needed".into(),
            url: None,
        };
        let adv_exact = Advisory {
            app_id: "chores".into(),
            versions: vec![],
            version: Some("1.0.0".into()),
            severity: "warning".into(),
            summary: "Bug in 1.0.0".into(),
            url: None,
        };
        let adv_all = Advisory {
            app_id: "broken".into(),
            versions: vec!["*".into()],
            version: None,
            severity: "critical".into(),
            summary: "Removed".into(),
            url: None,
        };
        let list = vec![adv_range, adv_exact, adv_all];
        assert!(matching_advisory(&list, "recipes", Some("1.1.5")).is_some());
        assert!(matching_advisory(&list, "recipes", Some("1.2.0")).is_none());
        assert!(matching_advisory(&list, "chores", Some("1.0.0")).is_some());
        assert!(matching_advisory(&list, "chores", Some("1.0.1")).is_none());
        assert!(matching_advisory(&list, "broken", Some("9.9.9")).is_some());
        assert!(matching_advisory(&list, "broken", None).is_some());
    }

    #[test]
    fn extracts_github_tarball_strips_prefix_and_scopes_path() {
        let pax_global = b"52 comment=9c3f1a8e4b2d0194f7a6c5e3b1d2a4f8c9e0b1a2\n";
        let gz = gzip_tar(&[
            ("pax_global_header", b'g', pax_global),
            ("repo-abc123/", b'5', b""),
            ("repo-abc123/README.md", b'0', b"# root readme"),
            ("repo-abc123/apps/sub/.gitignore", b'0', b"*.tmp\n"),
            ("repo-abc123/apps/sub/manifest.json", b'0', b"{\"id\":\"a\"}"),
            ("repo-abc123/apps/sub/index.html", b'0', b"<h1>hi</h1>"),
        ]);
        let files = extract_github_tarball(&gz, "apps/sub").unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files["manifest.json"], b"{\"id\":\"a\"}");
        assert_eq!(files["index.html"], b"<h1>hi</h1>");
        assert!(!files.contains_key(".gitignore"));
        assert!(!files.contains_key("README.md"));
    }

    #[test]
    fn rejects_traversal_symlinks_devices_and_oversized_archives() {
        let traversal = gzip_tar(&[("repo-1/../evil.txt", b'0', b"boom")]);
        assert!(extract_github_tarball(&traversal, ".").is_err());

        let abs = gzip_tar(&[("/etc/passwd", b'0', b"root")]);
        assert!(extract_github_tarball(&abs, ".").is_err());

        let win = gzip_tar(&[("C:/windows/win.ini", b'0', b"x")]);
        assert!(extract_github_tarball(&win, ".").is_err());

        let symlink = gzip_tar(&[
            ("repo-1/manifest.json", b'0', b"{}"),
            ("repo-1/link", b'2', b""),
        ]);
        assert!(extract_github_tarball(&symlink, ".").is_err());

        let hardlink = gzip_tar(&[
            ("repo-1/manifest.json", b'0', b"{}"),
            ("repo-1/hard", b'1', b""),
        ]);
        assert!(extract_github_tarball(&hardlink, ".").is_err());

        let device = gzip_tar(&[("repo-1/devnull", b'3', b"")]);
        assert!(extract_github_tarball(&device, ".").is_err());

        // Oversized header declaring > 50 MB triggers rejection before OOM.
        let mut tar = Vec::new();
        let mut header = [0u8; 512];
        header[..17].copy_from_slice(b"repo-1/giant.blob");
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        // 60 MB in octal
        let size_oct = format!("{:011o}\0", 60 * 1024 * 1024usize);
        header[124..136].copy_from_slice(size_oct.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[148..156].copy_from_slice(b"        ");
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        let cksum = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(cksum.as_bytes());
        tar.extend_from_slice(&header);
        tar.extend(std::iter::repeat_n(0u8, 1024));
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&tar).unwrap();
        let bomb = enc.finish().unwrap();
        assert!(extract_github_tarball(&bomb, ".").is_err());
    }

    #[test]
    fn parse_pax_records_rejects_malformed_overflow_and_truncated_headers_without_panicking() {
        // Length smaller than length-prefix + space (`body_start > rec_end`) must return InvalidArgument.
        assert!(matches!(
            parse_pax_records(b"1 a=b\n"),
            Err(Error::InvalidArgument(_))
        ));

        // Zero record length must return InvalidArgument.
        assert!(matches!(
            parse_pax_records(b"0 a=b\n"),
            Err(Error::InvalidArgument(_))
        ));

        // usize::MAX length overflow at pos == 0 and at pos > 0 must return InvalidArgument.
        let max_at_zero = format!("{} a=b\n", usize::MAX);
        assert!(matches!(
            parse_pax_records(max_at_zero.as_bytes()),
            Err(Error::InvalidArgument(_))
        ));
        let max_after_first = format!("10 a=1234\n{} a=b\n", usize::MAX);
        assert!(matches!(
            parse_pax_records(max_after_first.as_bytes()),
            Err(Error::InvalidArgument(_))
        ));

        // Truncated PAX header where declared record length exceeds buffer length.
        assert!(matches!(
            parse_pax_records(b"25 path=repo-1/a.js\n"),
            Err(Error::InvalidArgument(_))
        ));

        // Full tarball extraction with a malformed PAX record must cleanly return InvalidArgument.
        let malformed_pax_tar = gzip_tar(&[
            ("PaxHeaders.0/manifest.json", b'x', b"1 a=b\n"),
            ("repo-1/manifest.json", b'0', b"{}"),
        ]);
        assert!(matches!(
            extract_github_tarball(&malformed_pax_tar, "."),
            Err(Error::InvalidArgument(_))
        ));

        // Valid PAX records still parse cleanly.
        let (path, size) = parse_pax_records(b"20 path=repo-1/a.js\n11 size=42\n").unwrap();
        assert_eq!(path.as_deref(), Some("repo-1/a.js"));
        assert_eq!(size, Some(42));
    }
}

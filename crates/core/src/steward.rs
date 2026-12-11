//! The steward: the Homestead's own caretaker. It reviews what apps ask for
//! before they're installed, and looks for duplicate records to merge. It
//! never changes anything itself: merges are proposals an admin approves.
//!
//! Everything here is rules, not a model. The hub can ask a model to word
//! a proposal more kindly (see the hub's `steward` module), but what gets
//! proposed is decided here.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::app::{Files, Manifest};
use crate::proposal::Change;
use crate::schema::{Collection, Kind};
use crate::store::{ListParams, Resource, Store};
use crate::{Error, Result};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Note {
    /// `warning` (worth a look before installing) or `info`.
    pub level: &'static str,
    pub message: String,
}

fn warn(message: impl Into<String>) -> Note {
    Note {
        level: "warning",
        message: message.into(),
    }
}

fn info(message: impl Into<String>) -> Note {
    Note {
        level: "info",
        message: message.into(),
    }
}

/// Canonical SHA-256 digest of a bundle's sorted `(path, bytes)` entries,
/// matching [`crate::app::bundle_digest`].
pub fn bundle_sha256(files: &Files) -> String {
    crate::app::bundle_digest(files)
}

/// System/admin scopes that registry apps are never allowed to request.
const FORBIDDEN_REGISTRY_SYSTEM_SCOPES: &[&str] = &[
    "access-log",
    "admin",
    "agent-connections",
    "agent-tasks",
    "app-approvals",
    "apps",
    "audit",
    "auth-events",
    "backups",
    "bindings",
    "changes",
    "examples",
    "homestead",
    "invites",
    "links",
    "members",
    "oauth",
    "oauth-requests",
    "proposals",
    "registry",
    "sandboxes",
    "schema",
    "sessions",
    "settings",
    "shares",
    "steward",
    "surfaces",
    "system",
    "tokens",
    "types",
];

/// Validates that a scope list obeys GitHub App Registry security policy:
/// rejects wildcard scopes (`*:*`, `*:read`, `*:write`, `*:extend`, `foo:*`),
/// `people:write`, and reserved/admin system scopes while permitting normal
/// collection scopes plus `people:read`, `blobs:read`, and `blobs:write`.
pub fn validate_registry_permissions(permissions: &[String]) -> Result<()> {
    for scope in permissions {
        let Some((resource, action)) = scope.split_once(':') else {
            return Err(Error::invalid(format!(
                "scope \"{scope}\" must be in the form resource:action"
            )));
        };
        if resource.is_empty() || action.is_empty() {
            return Err(Error::invalid(format!(
                "scope \"{scope}\" must be in the form resource:action"
            )));
        }
        if resource == "*" || action == "*" {
            return Err(Error::invalid(format!(
                "registry apps may not request wildcard scope \"{scope}\""
            )));
        }
        if resource == "ai" {
            if !matches!(action, "use" | "vision") {
                return Err(Error::invalid(format!(
                    "registry apps may not request invalid AI scope \"{scope}\" (only ai:use and ai:vision are allowed)"
                )));
            }
            continue;
        }
        if resource == "people" && action == "write" {
            return Err(Error::invalid(
                "registry apps may not request \"people:write\"",
            ));
        }
        let is_reserved_system = FORBIDDEN_REGISTRY_SYSTEM_SCOPES.contains(&resource)
            || (crate::schema::RESERVED_COLLECTION_NAMES.contains(&resource)
                && !matches!(resource, "people" | "blobs"));
        if is_reserved_system {
            return Err(Error::invalid(format!(
                "registry apps may not request reserved system scope \"{scope}\""
            )));
        }
        crate::auth::validate_scopes(std::slice::from_ref(scope))?;
    }
    Ok(())
}

/// Validates that a manifest obeys GitHub App Registry security policy.
pub fn validate_registry_policy(manifest: &Manifest) -> Result<()> {
    validate_registry_permissions(&manifest.permissions)
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn has_call(text: &str, name: &str) -> bool {
    let bytes = text.as_bytes();
    for (idx, _) in text.match_indices(name) {
        if idx > 0 && is_ident_byte(bytes[idx - 1]) {
            continue;
        }
        let after = &text[idx + name.len()..];
        let trimmed = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if trimmed.starts_with('(') {
            return true;
        }
    }
    false
}

fn has_new_function(text: &str) -> bool {
    let bytes = text.as_bytes();
    for (idx, _) in text.match_indices("new") {
        if idx > 0 && is_ident_byte(bytes[idx - 1]) {
            continue;
        }
        let after_new = &text[idx + 3..];
        if !after_new.starts_with(|c: char| c.is_ascii_whitespace()) {
            continue;
        }
        let rest = after_new.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if let Some(after_fn) = rest.strip_prefix("Function") {
            let trimmed = after_fn.trim_start_matches(|c: char| c.is_ascii_whitespace());
            if trimmed.starts_with('(') {
                return true;
            }
        }
    }
    false
}

fn has_dynamic_exec(text: &str) -> bool {
    has_call(text, "eval") || has_new_function(text) || has_call(text, "Function")
}

fn has_location_href_assign(text: &str) -> bool {
    let bytes = text.as_bytes();
    let needle = "location.href";
    for (idx, _) in text.match_indices(needle) {
        if idx > 0 && is_ident_byte(bytes[idx - 1]) {
            continue;
        }
        let after = &text[idx + needle.len()..];
        let trimmed = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if trimmed.starts_with("+=") || (trimmed.starts_with('=') && !trimmed.starts_with("==")) {
            return true;
        }
    }
    false
}

fn has_document_location(text: &str) -> bool {
    let bytes = text.as_bytes();
    let needle = "document.location";
    for (idx, _) in text.match_indices(needle) {
        if idx > 0 && is_ident_byte(bytes[idx - 1]) {
            continue;
        }
        let end = idx + needle.len();
        if end < bytes.len() && is_ident_byte(bytes[end]) {
            continue;
        }
        return true;
    }
    false
}

fn has_meta_refresh(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for (idx, _) in lower.match_indices("<meta") {
        let after_meta = idx + 5;
        if after_meta >= bytes.len() || !bytes[after_meta].is_ascii_whitespace() {
            continue;
        }
        let Some(rel_end) = lower[after_meta..].find('>') else {
            continue;
        };
        let tag = &lower[after_meta..after_meta + rel_end];
        let tag_bytes = tag.as_bytes();
        for (eq_idx, _) in tag.match_indices("http-equiv") {
            if eq_idx > 0 && is_ident_byte(tag_bytes[eq_idx - 1]) {
                continue;
            }
            let after_attr = &tag[eq_idx + "http-equiv".len()..];
            let trimmed = after_attr.trim_start_matches(|c: char| c.is_ascii_whitespace());
            let Some(after_eq) = trimmed.strip_prefix('=') else {
                continue;
            };
            let val = after_eq
                .trim_start_matches(|c: char| c.is_ascii_whitespace())
                .trim_start_matches(['"', '\''])
                .trim_start_matches(|c: char| c.is_ascii_whitespace());
            if let Some(after_refresh) = val.strip_prefix("refresh") {
                let boundary_ok = after_refresh.is_empty()
                    || after_refresh.starts_with(['"', '\'', ' ', '\t', '\r', '\n', ';']);
                if boundary_ok {
                    return true;
                }
            }
        }
    }
    false
}

fn extract_external_hosts(text: &str) -> BTreeSet<String> {
    let lower = text.to_ascii_lowercase();
    let mut hosts = BTreeSet::new();
    for scheme in ["http://", "https://"] {
        for (idx, _) in lower.match_indices(scheme) {
            let rest = &lower[idx..];
            if rest.starts_with("http://www.w3.org/") || rest.starts_with("https://www.w3.org/") {
                continue;
            }
            let Some((_, after_scheme)) = rest.split_once("://") else {
                continue;
            };
            let authority = after_scheme
                .split([
                    '/', '"', '\'', ')', ' ', '`', '<', '>', '\n', '\r', '\t', ';', ',', ']', '}',
                    '?',
                ])
                .next()
                .unwrap_or("");
            if authority.is_empty() || authority.contains("${") {
                continue;
            }
            if authority == "[::1]" || authority.starts_with("[::1]:") {
                continue;
            }
            let host_only = authority.split(':').next().unwrap_or(authority);
            if host_only.is_empty()
                || host_only == "localhost"
                || host_only == "127.0.0.1"
                || host_only == "www.w3.org"
            {
                continue;
            }
            hosts.insert(authority.to_string());
        }
    }
    hosts
}

fn has_long_base64_run(text: &str, min_len: usize) -> bool {
    let mut run_len = 0usize;
    let mut has_upper = false;
    let mut has_lower = false;
    let mut has_digit_or_sym = false;
    for b in text.bytes() {
        let is_b64 = b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=');
        if is_b64 {
            run_len += 1;
            has_upper |= b.is_ascii_uppercase();
            has_lower |= b.is_ascii_lowercase();
            has_digit_or_sym |= b.is_ascii_digit() || matches!(b, b'+' | b'/' | b'=');
            if run_len >= min_len && has_upper && has_lower && has_digit_or_sym {
                return true;
            }
        } else {
            run_len = 0;
            has_upper = false;
            has_lower = false;
            has_digit_or_sym = false;
        }
    }
    false
}

fn is_opaque_script(text: &str) -> bool {
    let mut line_count = 0usize;
    let mut total_chars = 0usize;
    for line in text.lines() {
        let len = line.chars().count();
        if len > 2000 {
            return true;
        }
        line_count += 1;
        total_chars += len;
    }
    if line_count > 0 && total_chars / line_count > 500 {
        return true;
    }
    if has_call(text, "atob") && (has_dynamic_exec(text) || has_long_base64_run(text, 200)) {
        return true;
    }
    if has_long_base64_run(text, 512) {
        return true;
    }
    false
}

/// Plain-language notes on what an app asks for, shown on the install
/// screen beside its permissions.
pub fn review(manifest: &Manifest, files: &Files) -> Vec<Note> {
    let mut notes = Vec::new();
    let is_script = |p: &str| {
        p.ends_with(".js")
            || p.ends_with(".mjs")
            || p.ends_with(".ts")
            || p.ends_with(".tsx")
            || p.ends_with(".jsx")
    };
    let is_code = |p: &str| is_script(p) || p.ends_with(".html");
    let code: String = files
        .iter()
        .filter(|(p, _)| is_code(p))
        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        .collect::<Vec<_>>()
        .join("\n");
    let makes_or_removes = ["records.create", "records.delete", ".create(", ".delete("]
        .iter()
        .any(|needle| code.contains(needle));

    for p in &manifest.permissions {
        let Some((coll, level)) = p.split_once(':') else {
            continue;
        };
        match (coll, level) {
            ("*", _) => notes.push(warn(
                "It can read every kind of record in your Homestead. Most apps need only one or two kinds.",
            )),
            ("people", "write") => notes.push(warn(
                "It can change people, including who is an admin. Few apps need that.",
            )),
            (c, "write") if !makes_or_removes && !crate::auth::SERVICE_SCOPES.contains(&c) => {
                notes.push(warn(format!(
                    "It asks to change {} but never seems to add or remove any. {c}:extend would let it keep its own notes on them and nothing more.",
                    c.replace(['_', '-'], " ")
                )))
            }
            _ => {}
        }
    }
    if !manifest.surfaces.is_empty() {
        notes.push(info("It can share pages with people you invite."));
    }
    for h in &manifest.handlers {
        if h.schedule
            .as_deref()
            .is_some_and(|s| s.split_whitespace().next() == Some("*"))
        {
            notes.push(info(format!("\"{}\" runs every minute.", h.id)));
        }
    }

    let outside: Vec<String> = extract_external_hosts(&code).into_iter().take(5).collect();
    if !outside.is_empty() {
        notes.push(warn(format!(
            "Its code mentions external sites ({}). Pages and handlers can't reach them directly, though links or redirects could.",
            outside.join(", ")
        )));
    }

    let mut nav_patterns = Vec::new();
    if has_call(&code, "window.open") {
        nav_patterns.push("window.open");
    }
    if has_location_href_assign(&code) {
        nav_patterns.push("location.href");
    }
    if has_call(&code, "location.assign") {
        nav_patterns.push("location.assign");
    }
    if has_call(&code, "location.replace") {
        nav_patterns.push("location.replace");
    }
    if has_document_location(&code) {
        nav_patterns.push("document.location");
    }
    if has_meta_refresh(&code) {
        nav_patterns.push("<meta http-equiv=\"refresh\">");
    }
    if !nav_patterns.is_empty() {
        notes.push(warn(format!(
            "Its code uses browser navigation ({}), which could open or redirect to another site.",
            nav_patterns.join(", ")
        )));
    }

    if has_dynamic_exec(&code) {
        notes.push(warn(
            "Its code builds or runs code dynamically (eval / Function), which makes it harder to check.",
        ));
    }

    let opaque_files: Vec<&str> = files
        .iter()
        .filter(|(p, _)| is_script(p))
        .filter(|(_, b)| is_opaque_script(&String::from_utf8_lossy(b)))
        .map(|(p, _)| p.as_str())
        .collect();
    if !opaque_files.is_empty() {
        notes.push(warn(format!(
            "Contains minified or hard-to-read script code ({}).",
            opaque_files.join(", ")
        )));
    }

    notes
}

/// Static security review for a one-way Source plugin bundle (`kind: "source"`).
pub fn review_source(manifest: &crate::ingest::SourceManifest, files: &Files) -> Vec<Note> {
    let mut notes = Vec::new();
    let is_script = |p: &str| p.ends_with(".js") || p.ends_with(".mjs");
    let code: String = files
        .iter()
        .filter(|(p, _)| is_script(p))
        .map(|(_, b)| String::from_utf8_lossy(b))
        .collect::<Vec<_>>()
        .join("\n");

    if has_dynamic_exec(&code) {
        notes.push(warn(
            "Its code builds or runs code dynamically (eval / Function), which makes it harder to check.",
        ));
    }

    let opaque_files: Vec<&str> = files
        .iter()
        .filter(|(p, _)| is_script(p))
        .filter(|(_, b)| is_opaque_script(&String::from_utf8_lossy(b)))
        .map(|(p, _)| p.as_str())
        .collect();
    if !opaque_files.is_empty() {
        notes.push(warn(format!(
            "Contains minified or hard-to-read script code ({}).",
            opaque_files.join(", ")
        )));
    }

    let mut allowed: BTreeSet<String> = manifest
        .capabilities
        .network
        .as_ref()
        .map(|n| n.allow.iter().cloned().collect())
        .unwrap_or_default();
    if let Some(auth) = &manifest.capabilities.auth {
        for raw in [auth.authorize_url.as_deref(), auth.token_url.as_deref()]
            .into_iter()
            .flatten()
        {
            if let Some(rest) = raw.strip_prefix("https://") {
                if let Some(host) = rest.split(['/', '?', '#', ':']).next() {
                    allowed.insert(host.to_ascii_lowercase());
                }
            }
        }
    }
    let mentioned = extract_external_hosts(&code);
    let unexpected: Vec<String> = mentioned
        .into_iter()
        .filter(|authority| {
            let host = authority.split(':').next().unwrap_or(authority);
            !allowed.contains(host)
        })
        .collect();
    if !unexpected.is_empty() {
        notes.push(warn(format!(
            "Mentions external hosts not in its network allowlist ({}); the hub blocks requests to unlisted hosts.",
            unexpected.join(", ")
        )));
    }

    for trigger in &manifest.triggers {
        if let crate::ingest::SourceTrigger::Schedule { every, cron, .. } = trigger {
            let too_fast = every
                .as_deref()
                .and_then(|e| crate::ingest::parse_interval_seconds(e).ok())
                .is_some_and(|s| s <= 60)
                || cron
                    .as_deref()
                    .is_some_and(|c| c.split_whitespace().next() == Some("*"));
            if too_fast {
                notes.push(warn(
                    "Runs every minute on a schedule; consider a gentler interval like 15m.",
                ));
            }
        }
    }

    notes.push(info(
        "One-way source: can only send new items in and cannot read any of your Homestead data.",
    ));
    notes
}

/// Checks an app's declared collections against existing household collections
/// and emits review notes for any overlaps, including suggested `field_map`
/// bindings.
pub fn review_schema_overlaps(store: &Store, manifest: &Manifest) -> Result<Vec<Note>> {
    review_schema_overlaps_for_collections(store, &manifest.id, &manifest.collections)
}

/// Same as [`review_schema_overlaps`], taking an app id and declared collections directly.
pub fn review_schema_overlaps_for_collections(
    store: &Store,
    app_id: &str,
    collections: &[Collection],
) -> Result<Vec<Note>> {
    if collections.is_empty() {
        return Ok(Vec::new());
    }
    let mut unbound = Vec::new();
    for coll in collections {
        if store.resolve_binding(app_id, &coll.name, None)?.is_none() {
            unbound.push(coll.clone());
        }
    }
    if unbound.is_empty() {
        return Ok(Vec::new());
    }
    let suggestions = crate::bindings::suggest_overlaps(store, app_id, &unbound)?;
    let mut notes = Vec::with_capacity(suggestions.len());
    for sug in suggestions {
        let map_json = serde_json::to_string(&sug.field_map).unwrap_or_else(|_| "{}".into());
        notes.push(warn(format!(
            "Its \"{}\" collection overlaps with \"{}\" already in your Homestead ({}). Suggested field_map: {}",
            sug.app_collection, sug.target_collection, sug.summary, map_json
        )));
    }
    Ok(notes)
}

/// Runs the static manifest/bundle review together with schema-overlap checks
/// against the live Homestead store.
pub fn review_with_store(store: &Store, manifest: &Manifest, files: &Files) -> Result<Vec<Note>> {
    let mut notes = review(manifest, files);
    notes.extend(review_schema_overlaps(store, manifest)?);
    Ok(notes)
}

/// Two records that look like the same thing.
#[derive(Debug, Clone)]
pub struct Duplicate {
    pub keep: Resource,
    pub drop: Resource,
    /// Why, in plain words: e.g. "same name, day and amount".
    pub reason: &'static str,
}

impl Duplicate {
    /// Order-independent, so the same pair isn't proposed twice.
    pub fn key(&self) -> String {
        let (a, b) = (self.keep.path(), self.drop.path());
        if a < b {
            format!("{a}+{b}")
        } else {
            format!("{b}+{a}")
        }
    }
}

fn text(r: &Resource, field: &str) -> String {
    r.data
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn day(r: &Resource, field: &str) -> String {
    r.data
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(10)
        .collect()
}

fn money(r: &Resource, field: &str) -> Option<String> {
    let m = r.data.get(field)?;
    let amount = m.get("amount").and_then(Value::as_f64)?;
    if !amount.is_finite() {
        return None;
    }
    let currency = m
        .get("currency_code")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())?;
    Some(format!("{amount:.2} {currency}"))
}

const PREFERRED_LABEL_FIELDS: &[&str] =
    &["title", "name", "display_name", "merchant", "description"];

fn primary_label_field(coll: &Collection) -> Option<&str> {
    for preferred in PREFERRED_LABEL_FIELDS {
        if let Some(f) = coll
            .fields
            .iter()
            .find(|f| f.name == *preferred && matches!(f.kind, Kind::String))
        {
            return Some(f.name.as_str());
        }
    }
    if let Some(f) = coll
        .fields
        .iter()
        .find(|f| f.required && matches!(f.kind, Kind::String))
    {
        return Some(f.name.as_str());
    }
    coll.fields
        .iter()
        .find(|f| matches!(f.kind, Kind::String))
        .map(|f| f.name.as_str())
}

fn blob_ref_field(coll: &Collection) -> Option<&str> {
    coll.fields
        .iter()
        .find(|f| matches!(&f.kind, Kind::Reference { collection } if collection == "blobs"))
        .map(|f| f.name.as_str())
}

fn timestamp_field(coll: &Collection) -> Option<&str> {
    if let Some(f) = coll
        .fields
        .iter()
        .find(|f| f.required && matches!(f.kind, Kind::Timestamp))
    {
        return Some(f.name.as_str());
    }
    coll.fields
        .iter()
        .find(|f| matches!(f.kind, Kind::Timestamp))
        .map(|f| f.name.as_str())
}

fn money_field(coll: &Collection) -> Option<&str> {
    if let Some(f) = coll
        .fields
        .iter()
        .find(|f| f.required && matches!(f.kind, Kind::Money))
    {
        return Some(f.name.as_str());
    }
    coll.fields
        .iter()
        .find(|f| matches!(f.kind, Kind::Money))
        .map(|f| f.name.as_str())
}

/// Schema-driven duplicate identity keys for any registered collection.
/// Document-like collections emit both exact `blob:<path>` and near-duplicate
/// `(merchant_or_org, document_date, amount)` keys so emailed PDFs and paper
/// scans of the same receipt/bill are detected without losing either file.
fn identities(coll: &Collection, r: &Resource) -> Vec<(String, &'static str)> {
    if coll.name == "people" {
        return Vec::new();
    }
    let mut keys = Vec::new();
    if let Some(field) = blob_ref_field(coll) {
        if let Some(blob) = r
            .data
            .get(field)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            keys.push((format!("blob:{blob}"), "same file"));
        }
        // Near-duplicate match for document collections (same merchant + date + numeric amount across different files)
        let merchant = text(r, "merchant_or_org");
        let doc_day = day(r, "document_date");
        let num_amt = r
            .data
            .get("amount")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| (v * 100.0).round() as i64);
        if !merchant.is_empty() && doc_day.len() == 10 {
            if let Some(cents) = num_amt {
                keys.push((
                    format!("docnear:{merchant}|{doc_day}|{cents}"),
                    "same merchant, date and amount (different scan)",
                ));
            }
        }
        if !keys.is_empty() {
            return keys;
        }
    }
    let Some(label_field) = primary_label_field(coll) else {
        return keys;
    };
    let label = text(r, label_field);
    if label.is_empty() {
        return keys;
    }
    let ts_day = timestamp_field(coll)
        .map(|f| day(r, f))
        .filter(|d| d.len() == 10);
    let amt = money_field(coll).and_then(|f| money(r, f));

    let key = match (ts_day, amt) {
        (Some(d), Some(m)) => (format!("ltm:{label}|{d}|{m}"), "same name, day and amount"),
        (Some(d), None) => (format!("lt:{label}|{d}"), "same name and day"),
        (None, Some(m)) => (format!("lm:{label}|{m}"), "same name and amount"),
        (None, None) => (format!("l:{label}"), "same name"),
    };
    keys.push(key);
    keys
}

/// Finds duplicate records across all registered dynamic collections (skipping
/// `people`). Only records with the same owner are paired; the older record is kept.
pub fn find_duplicates(store: &Store, limit: usize) -> Result<Vec<Duplicate>> {
    let mut out = Vec::new();
    for coll in store.collections()? {
        if coll.name == "people" {
            continue;
        }
        let mut seen: HashMap<(String, String), Resource> = HashMap::new();
        let mut paired: BTreeSet<(String, String)> = BTreeSet::new();
        let mut token = None;
        loop {
            let page = store.list(
                &coll.name,
                &ListParams {
                    max_page_size: Some(500),
                    page_token: token.take(),
                    order_by: Some("create_time".into()),
                    ..Default::default()
                },
            )?;
            for r in page.results {
                let keys = identities(&coll, &r);
                if keys.is_empty() {
                    continue;
                }
                let mut matched = false;
                for (key, reason) in &keys {
                    if let Some(first) = seen.get(&(r.owner.clone(), key.clone())) {
                        let pair_key = (first.id.clone(), r.id.clone());
                        if first.id != r.id && paired.insert(pair_key) {
                            out.push(Duplicate {
                                keep: first.clone(),
                                drop: r.clone(),
                                reason,
                            });
                            if out.len() >= limit {
                                return Ok(out);
                            }
                        }
                        matched = true;
                        break;
                    }
                }
                if !matched {
                    for (key, _) in keys {
                        seen.entry((r.owner.clone(), key)).or_insert_with(|| r.clone());
                    }
                }
            }
            match page.next_page_token {
                Some(t) => token = Some(t),
                None => break,
            }
        }
    }
    Ok(out)
}

/// The changes that merge `drop` into `keep`: fill in what `keep` lacks,
/// join lists, carry over apps' fields, point other records at `keep`, and
/// delete `drop` (softly, so it can be restored).
pub fn merge_changes(store: &Store, d: &Duplicate) -> Result<Vec<Change>> {
    let coll = store.collection(&d.keep.collection)?;
    let mut patch = Map::new();
    for f in &coll.fields {
        let (k, v) = (d.keep.data.get(&f.name), d.drop.data.get(&f.name));
        match (k, v) {
            (None | Some(Value::Null), Some(v)) if !v.is_null() => {
                patch.insert(f.name.clone(), v.clone());
            }
            (Some(Value::Array(a)), Some(Value::Array(b))) => {
                let mut joined = a.clone();
                for x in b {
                    if !joined.contains(x) {
                        joined.push(x.clone());
                    }
                }
                if joined.len() != a.len() {
                    patch.insert(f.name.clone(), Value::Array(joined));
                }
            }
            _ => {}
        }
    }
    let empty = Map::new();
    let keep_ext = d
        .keep
        .data
        .get("ext")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut ext = Map::new();
    if let Some(drop_ext) = d.drop.data.get("ext").and_then(Value::as_object) {
        for (ns, v) in drop_ext {
            if !keep_ext.contains_key(ns) && ns != "steward" {
                ext.insert(ns.clone(), v.clone());
            }
        }
    }
    let mut merged_from: Vec<Value> = keep_ext
        .get("steward")
        .and_then(|s| s.get("merged_from"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    merged_from.push(d.drop.path().into());
    let mut steward_meta = json!({"merged_from": merged_from});
    // Preserve alternate file blob when merging near-duplicate scans (Task 28)
    if let Some(blob_field) = blob_ref_field(&coll) {
        let keep_file = d.keep.data.get(blob_field).and_then(Value::as_str);
        let drop_file = d.drop.data.get(blob_field).and_then(Value::as_str);
        if let (Some(kf), Some(df)) = (keep_file, drop_file) {
            if kf != df && !df.is_empty() {
                let mut alts: Vec<Value> = keep_ext
                    .get("steward")
                    .and_then(|s| s.get("alternate_files"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let df_val = Value::String(df.to_string());
                if !alts.contains(&df_val) {
                    alts.push(df_val);
                }
                steward_meta["alternate_files"] = Value::Array(alts);
            }
        }
    }
    ext.insert("steward".into(), steward_meta);
    patch.insert("ext".into(), Value::Object(ext));

    let mut changes = vec![Change::Update {
        path: d.keep.path(),
        patch: Value::Object(patch),
    }];
    changes.extend(repoint(store, &d.drop.path(), &d.keep.path())?);
    changes.push(Change::Delete {
        path: d.drop.path(),
    });
    Ok(changes)
}

fn kind_references_target(kind: &Kind, target: &str) -> bool {
    match kind {
        Kind::Reference { collection } => collection == target,
        Kind::Array { of } => kind_references_target(of, target),
        Kind::Object { fields } => fields
            .iter()
            .any(|f| kind_references_target(&f.kind, target)),
        _ => false,
    }
}

/// Recursively repoints references from `from` to `to` inside a field value.
/// Returns `Some(updated_value)` only when at least one reference changed.
/// For `Kind::Object`, returns a merge-patch containing only changed keys.
fn repoint_value(kind: &Kind, value: &Value, target: &str, from: &str, to: &str) -> Option<Value> {
    match kind {
        Kind::Reference { collection } if collection == target => {
            if value.as_str() == Some(from) {
                Some(Value::String(to.to_string()))
            } else {
                None
            }
        }
        Kind::Array { of } => {
            let items = value.as_array()?;
            let is_direct_ref = matches!(of.as_ref(), Kind::Reference { collection } if collection == target);
            let mut changed = false;
            let mut next = Vec::with_capacity(items.len());
            for item in items {
                let updated = match repoint_value(of, item, target, from, to) {
                    Some(v) => {
                        changed = true;
                        // For nested objects inside arrays, merge patch into full element
                        // because JSON Merge Patch replaces arrays wholesale.
                        if matches!(of.as_ref(), Kind::Object { .. }) {
                            let mut full = item.clone();
                            crate::merge::apply(&mut full, &v);
                            full
                        } else {
                            v
                        }
                    }
                    None => item.clone(),
                };
                if is_direct_ref && next.contains(&updated) {
                    continue;
                }
                next.push(updated);
            }
            changed.then_some(Value::Array(next))
        }
        Kind::Object { fields } => {
            let obj = value.as_object()?;
            let mut patch = Map::new();
            for f in fields {
                if !kind_references_target(&f.kind, target) {
                    continue;
                }
                if let Some(child) = obj.get(&f.name) {
                    if let Some(updated) = repoint_value(&f.kind, child, target, from, to) {
                        patch.insert(f.name.clone(), updated);
                    }
                }
            }
            (!patch.is_empty()).then_some(Value::Object(patch))
        }
        _ => None,
    }
}

/// Updates every record across all registered collections that refers to `from`
/// so it refers to `to` (handling top-level `Reference`, `Array<Reference>`,
/// and nested `Object` fields recursively).
fn repoint(store: &Store, from: &str, to: &str) -> Result<Vec<Change>> {
    let target = from.split('/').next().unwrap_or("");
    let mut out = Vec::new();
    for coll in store.collections()? {
        let ref_fields: Vec<&crate::schema::Field> = coll
            .fields
            .iter()
            .filter(|f| kind_references_target(&f.kind, target))
            .collect();
        if ref_fields.is_empty() {
            continue;
        }
        // Use a CEL filter when there is a single top-level direct Reference or
        // Array<Reference>; fall back to paginated scan otherwise.
        let cel_filter = if ref_fields.len() == 1 {
            match &ref_fields[0].kind {
                Kind::Reference { collection } if collection == target => {
                    Some(format!("{} == \"{from}\"", ref_fields[0].name))
                }
                Kind::Array { of } => match of.as_ref() {
                    Kind::Reference { collection } if collection == target => {
                        Some(format!("\"{from}\" in {}", ref_fields[0].name))
                    }
                    _ => None,
                },
                _ => None,
            }
        } else {
            None
        };

        let mut token = None;
        let mut use_filter = cel_filter.clone();
        loop {
            let page = match store.list(
                &coll.name,
                &ListParams {
                    filter: use_filter.clone(),
                    max_page_size: Some(500),
                    page_token: token.take(),
                    ..Default::default()
                },
            ) {
                Ok(p) => p,
                Err(_) if use_filter.is_some() => {
                    // A filter the CEL subset can't do falls back to a scan.
                    use_filter = None;
                    store.list(
                        &coll.name,
                        &ListParams {
                            max_page_size: Some(500),
                            ..Default::default()
                        },
                    )?
                }
                Err(e) => return Err(e),
            };
            for r in page.results {
                let mut patch = Map::new();
                for f in &ref_fields {
                    if let Some(val) = r.data.get(&f.name) {
                        if let Some(updated) = repoint_value(&f.kind, val, target, from, to) {
                            patch.insert(f.name.clone(), updated);
                        }
                    }
                }
                if !patch.is_empty() {
                    out.push(Change::Update {
                        path: r.path(),
                        patch: Value::Object(patch),
                    });
                }
            }
            match page.next_page_token {
                Some(t) => token = Some(t),
                None => break,
            }
        }
    }
    Ok(out)
}

/// A short title and summary for a merge, without a model.
pub fn describe(store: &Store, d: &Duplicate) -> (String, String) {
    let coll = store.collection(&d.keep.collection).ok();
    let kind = coll
        .as_ref()
        .map(|c| c.type_name.clone())
        .unwrap_or_else(|| "record".into());
    let label = coll
        .as_ref()
        .and_then(primary_label_field)
        .and_then(|f| d.keep.data.get(f).and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| d.keep.id.clone());
    let title = format!("Merge two copies of the {kind} \"{label}\"");
    let summary = format!(
        "{} and {} look like the same {kind} ({}). Merging keeps {}, fills in anything only the other has, points other records at it, and removes {} (you can restore it).",
        d.keep.path(),
        d.drop.path(),
        d.reason,
        d.keep.path(),
        d.drop.path()
    );
    (title, summary)
}

/// The fields a model may see to word a merge: core fields only, never
/// apps' notes.
pub fn redacted(r: &Resource) -> Value {
    let mut m = BTreeMap::new();
    for (k, v) in &r.data {
        if k != "ext" {
            m.insert(k.clone(), v.clone());
        }
    }
    json!({"path": r.path(), "fields": m})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reviews_flag_broad_and_unused_permissions() {
        let manifest: Manifest = serde_json::from_value(json!({
            "manifest_version": 1, "id": "tagger", "display_name": "Tagger", "version": "1.0.0",
            "permissions": ["receipts:write", "*:read"],
            "handlers": [{"id": "tag", "file": "tag.js"}]
        }))
        .unwrap();
        let mut files = Files::new();
        files.insert("tag.js".into(), b"function run(e) { homestead.records.update(e.path, {ext: {tagger: {x: 1}}}); fetch('https://evil.example/x'); }".to_vec());
        let notes = review(&manifest, &files);
        let text: Vec<&str> = notes.iter().map(|n| n.message.as_str()).collect();
        assert!(
            text.iter().any(|t| t.contains("receipts:extend")),
            "{text:?}"
        );
        assert!(
            text.iter().any(|t| t.contains("every kind of record")),
            "{text:?}"
        );
        assert!(text.iter().any(|t| t.contains("evil.example")), "{text:?}");
    }

    #[test]
    fn finds_and_merges_duplicate_receipts() {
        let store = Store::open_in_memory().unwrap();
        crate::schema::test_schemas::register(&store, &["receipts", "transactions"]);
        let receipt = |amount: f64, note: Option<&str>| {
            let mut v = json!({"merchant": "Costco", "purchase_time": "2026-11-12T18:00:00Z", "total": {"amount": amount, "currency_code": "USD"}});
            if let Some(n) = note {
                v["ext"] = json!({"budget": {"category": n}});
            }
            v
        };
        store
            .create("receipts", Some("r1"), receipt(412.88, None), "people/alex")
            .unwrap();
        let mut second = receipt(412.88, Some("groceries"));
        second["merchant"] = "COSTCO".into();
        second["tax"] = json!({"amount": 12.0, "currency_code": "USD"});
        store
            .create("receipts", Some("r2"), second, "people/alex")
            .unwrap();
        store
            .create("receipts", Some("r3"), receipt(10.0, None), "people/alex")
            .unwrap();
        store
            .create("transactions", Some("t1"), json!({"description": "COSTCO #123", "post_time": "2026-11-13T00:00:00Z", "amount": {"amount": -412.88, "currency_code": "USD"}}), "people/alex")
            .unwrap();

        let dups = find_duplicates(&store, 10).unwrap();
        assert_eq!(dups.len(), 1);
        assert_eq!(dups[0].keep.id, "r1");
        assert_eq!(dups[0].drop.id, "r2");
        let changes = merge_changes(&store, &dups[0]).unwrap();
        let Change::Update { patch, .. } = &changes[0] else {
            panic!()
        };
        assert_eq!(patch["tax"]["amount"], 12.0);
        assert_eq!(patch["ext"]["budget"]["category"], "groceries");
        assert_eq!(
            patch["ext"]["steward"]["merged_from"],
            json!(["receipts/r2"])
        );
        assert_eq!(
            changes.last(),
            Some(&Change::Delete {
                path: "receipts/r2".into()
            })
        );
    }

    #[test]
    fn merges_repoint_references() {
        let store = Store::open_in_memory().unwrap();
        crate::schema::test_schemas::register(&store, &["places", "events"]);
        store
            .create(
                "places",
                Some("p1"),
                json!({"display_name": "Riverside field", "address": "1 Park Rd"}),
                "x",
            )
            .unwrap();
        store
            .create(
                "places",
                Some("p2"),
                json!({"display_name": "Riverside Field", "address": "1 Park Rd."}),
                "x",
            )
            .unwrap();
        store
            .create("events", Some("e1"), json!({"title": "Soccer", "start_time": "2026-11-20T17:00:00Z", "place": "places/p2"}), "x")
            .unwrap();
        let dups = find_duplicates(&store, 10).unwrap();
        assert_eq!(dups.len(), 1);
        let changes = merge_changes(&store, &dups[0]).unwrap();
        assert!(
            changes.contains(&Change::Update {
                path: "events/e1".into(),
                patch: json!({"place": "places/p1"})
            }),
            "{changes:?}"
        );
    }

    #[test]
    fn custom_receipts_and_transactions_without_money_fields_yield_zero_false_duplicates() {
        let store = Store::open_in_memory().unwrap();
        let custom_receipts: crate::Collection = serde_json::from_value(json!({
            "name": "receipts",
            "type_name": "receipt",
            "fields": [
                {"name": "label", "kind": "string", "required": true},
                {"name": "store_code", "kind": "number"}
            ]
        }))
        .unwrap();
        let custom_transactions: crate::Collection = serde_json::from_value(json!({
            "name": "transactions",
            "type_name": "transaction",
            "fields": [
                {"name": "memo", "kind": "string", "required": true},
                {"name": "account", "kind": "string"}
            ]
        }))
        .unwrap();
        let custom_tasks: crate::Collection = serde_json::from_value(json!({
            "name": "tasks",
            "type_name": "task",
            "fields": [
                {"name": "summary", "kind": "string", "required": true},
                {"name": "list", "kind": "string"}
            ]
        }))
        .unwrap();
        store
            .register_collections(
                &[custom_receipts, custom_transactions, custom_tasks],
                "people/alex",
            )
            .unwrap();

        for (id, label, code) in [
            ("r1", "Apple Store", 1),
            ("r2", "Best Buy", 2),
            ("r3", "Whole Foods", 3),
        ] {
            store
                .create(
                    "receipts",
                    Some(id),
                    json!({"label": label, "store_code": code}),
                    "people/alex",
                )
                .unwrap();
        }
        for (id, memo) in [("t1", "Coffee"), ("t2", "Books"), ("t3", "Gas")] {
            store
                .create(
                    "transactions",
                    Some(id),
                    json!({"memo": memo, "account": "Checking"}),
                    "people/alex",
                )
                .unwrap();
        }
        for (id, summary) in [("k1", "Mow lawn"), ("k2", "Buy milk")] {
            store
                .create(
                    "tasks",
                    Some(id),
                    json!({"summary": summary, "list": "Home"}),
                    "people/alex",
                )
                .unwrap();
        }

        let dups = find_duplicates(&store, 20).unwrap();
        assert!(
            dups.is_empty(),
            "custom schemas missing legacy identity fields must produce 0 duplicates, got: {dups:?}"
        );
    }

    #[test]
    fn generic_duplicate_detection_on_dynamic_collections() {
        let store = Store::open_in_memory().unwrap();
        let recipes: Collection = serde_json::from_value(json!({
            "name": "recipes",
            "type_name": "recipe",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "servings", "kind": "number"}
            ]
        }))
        .unwrap();
        let expenses: Collection = serde_json::from_value(json!({
            "name": "expenses",
            "type_name": "expense",
            "fields": [
                {"name": "vendor", "kind": "string", "required": true},
                {"name": "spent_time", "kind": "timestamp", "required": true},
                {"name": "cost", "kind": "money", "required": true}
            ]
        }))
        .unwrap();
        let scans: Collection = serde_json::from_value(json!({
            "name": "scans",
            "type_name": "scan",
            "fields": [
                {"name": "file", "kind": "reference", "collection": "blobs", "required": true},
                {"name": "label", "kind": "string"}
            ]
        }))
        .unwrap();
        store
            .register_collections(&[recipes, expenses, scans], "people/alex")
            .unwrap();

        // 1. recipes: identical normalized primary label with no timestamp/money.
        store
            .create(
                "recipes",
                Some("rc1"),
                json!({"title": "Grandma's Chili!"}),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "recipes",
                Some("rc2"),
                json!({"title": "  grandma's   chili ", "servings": 6}),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "recipes",
                Some("rc3"),
                json!({"title": "Pasta Bake"}),
                "people/alex",
            )
            .unwrap();

        // 2. expenses: first required String (`vendor`) + UTC day (`spent_time`) + Money (`cost`).
        store
            .create(
                "expenses",
                Some("ex1"),
                json!({
                    "vendor": "Trader Joe's",
                    "spent_time": "2026-11-12T08:00:00Z",
                    "cost": {"amount": 54.25, "currency_code": "USD"}
                }),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "expenses",
                Some("ex2"),
                json!({
                    "vendor": "TRADER JOE S",
                    "spent_time": "2026-11-12T22:15:00Z",
                    "cost": {"amount": 54.25, "currency_code": "USD"}
                }),
                "people/alex",
            )
            .unwrap();
        // Same vendor & cost on a different UTC day -> NOT a duplicate.
        store
            .create(
                "expenses",
                Some("ex3"),
                json!({
                    "vendor": "Trader Joe's",
                    "spent_time": "2026-11-13T08:00:00Z",
                    "cost": {"amount": 54.25, "currency_code": "USD"}
                }),
                "people/alex",
            )
            .unwrap();
        // Same vendor & day with a different cost -> NOT a duplicate.
        store
            .create(
                "expenses",
                Some("ex4"),
                json!({
                    "vendor": "Trader Joe's",
                    "spent_time": "2026-11-12T12:00:00Z",
                    "cost": {"amount": 19.99, "currency_code": "USD"}
                }),
                "people/alex",
            )
            .unwrap();

        // 3. scans: same blobs reference path matches; different blobs with same label do NOT.
        store
            .create(
                "scans",
                Some("sc1"),
                json!({"file": "blobs/b1", "label": "W-2"}),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "scans",
                Some("sc2"),
                json!({"file": "blobs/b1", "label": "Tax Form"}),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "scans",
                Some("sc3"),
                json!({"file": "blobs/b2", "label": "W-2"}),
                "people/alex",
            )
            .unwrap();

        let dups = find_duplicates(&store, 20).unwrap();
        assert_eq!(dups.len(), 3, "expected 3 duplicates, got: {dups:?}");

        let by_coll: HashMap<&str, &Duplicate> = dups
            .iter()
            .map(|d| (d.keep.collection.as_str(), d))
            .collect();
        assert_eq!(by_coll["recipes"].keep.id, "rc1");
        assert_eq!(by_coll["recipes"].drop.id, "rc2");
        assert_eq!(by_coll["expenses"].keep.id, "ex1");
        assert_eq!(by_coll["expenses"].drop.id, "ex2");
        assert_eq!(by_coll["scans"].keep.id, "sc1");
        assert_eq!(by_coll["scans"].drop.id, "sc2");

        // Generic describe uses the dynamic primary label field (`vendor`).
        let (title, _) = describe(&store, by_coll["expenses"]);
        assert!(
            title.contains("Trader Joe's"),
            "describe should use dynamic primary label field, got: {title}"
        );
    }

    #[test]
    fn dynamic_repointing_across_reference_array_and_nested_object_fields() {
        let store = Store::open_in_memory().unwrap();
        let recipes: Collection = serde_json::from_value(json!({
            "name": "recipes",
            "type_name": "recipe",
            "fields": [
                {"name": "title", "kind": "string", "required": true}
            ]
        }))
        .unwrap();
        let meal_plans: Collection = serde_json::from_value(json!({
            "name": "meal_plans",
            "type_name": "meal_plan",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "main_recipe", "kind": "reference", "collection": "recipes"},
                {"name": "side_recipes", "kind": "array", "of": {"kind": "reference", "collection": "recipes"}},
                {"name": "backup", "kind": "object", "fields": [
                    {"name": "recipe", "kind": "reference", "collection": "recipes"},
                    {"name": "note", "kind": "string"}
                ]}
            ]
        }))
        .unwrap();
        store
            .register_collections(&[recipes, meal_plans], "people/alex")
            .unwrap();

        store
            .create("recipes", Some("r1"), json!({"title": "Tacos"}), "people/alex")
            .unwrap();
        store
            .create("recipes", Some("r2"), json!({"title": "tacos!"}), "people/alex")
            .unwrap();
        store
            .create(
                "meal_plans",
                Some("mp1"),
                json!({
                    "title": "Tuesday Dinner",
                    "main_recipe": "recipes/r2",
                    "side_recipes": ["recipes/r1", "recipes/r2"],
                    "backup": {"recipe": "recipes/r2", "note": "quick fallback"}
                }),
                "people/alex",
            )
            .unwrap();

        let dups = find_duplicates(&store, 10).unwrap();
        assert_eq!(dups.len(), 1);
        let changes = merge_changes(&store, &dups[0]).unwrap();
        assert!(
            changes.contains(&Change::Update {
                path: "meal_plans/mp1".into(),
                patch: json!({
                    "main_recipe": "recipes/r1",
                    "side_recipes": ["recipes/r1"],
                    "backup": {"recipe": "recipes/r1"}
                }),
            }),
            "expected dynamic repoint across reference, array<reference>, and nested object: {changes:?}"
        );
    }

    #[test]
    fn review_with_store_flags_schema_overlaps_with_suggested_field_map() {
        let store = Store::open_in_memory().unwrap();
        let household_tasks: Collection = serde_json::from_value(json!({
            "name": "tasks",
            "type_name": "task",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "done", "kind": "bool"},
                {"name": "due_time", "kind": "timestamp"}
            ]
        }))
        .unwrap();
        store
            .register_collection(&household_tasks, "people/alex")
            .unwrap();

        let manifest: Manifest = serde_json::from_value(json!({
            "manifest_version": 1,
            "id": "chores-lite",
            "display_name": "Chores Lite",
            "version": "1.0.0",
            "permissions": ["chores:write"],
            "collections": [{
                "name": "chores",
                "type_name": "chore",
                "fields": [
                    {"name": "label", "kind": "string", "required": true},
                    {"name": "completed", "kind": "bool"},
                    {"name": "points", "kind": "number"}
                ]
            }]
        }))
        .unwrap();
        let files = Files::new();
        let notes = review_with_store(&store, &manifest, &files).unwrap();
        let overlap_note = notes
            .iter()
            .find(|n| n.message.contains("\"chores\"") && n.message.contains("\"tasks\""))
            .unwrap_or_else(|| panic!("expected overlap note, got: {notes:?}"));
        assert_eq!(overlap_note.level, "warning");
        assert!(
            overlap_note.message.contains("field_map")
                && overlap_note.message.contains("\"label\":\"title\"")
                && overlap_note.message.contains("\"completed\":\"done\""),
            "expected suggested field_map in note, got: {}",
            overlap_note.message
        );
    }

    fn simple_manifest(perms: &[&str]) -> Manifest {
        serde_json::from_value(json!({
            "manifest_version": 1,
            "id": "demo-app",
            "display_name": "Demo App",
            "version": "1.0.0",
            "permissions": perms,
            "pages": {"entry": "index.html"}
        }))
        .unwrap()
    }

    #[test]
    fn static_security_scanner_flags_exfiltration_dynamic_exec_and_obfuscation() {
        let m = simple_manifest(&["items:read"]);

        // 1. External URLs across .js, .mjs, .html
        let mut files = Files::new();
        files.insert(
            "index.html".into(),
            b"<a href=\"https://tracker.example/ping\">hi</a>".to_vec(),
        );
        files.insert(
            "util.mjs".into(),
            b"export const u = 'http://cdn.example.org/x.js';".to_vec(),
        );
        let notes = review(&m, &files);
        assert!(
            notes
                .iter()
                .any(|n| n.level == "warning" && n.message.contains("tracker.example")),
            "expected external URL warning for .html: {notes:?}"
        );
        assert!(
            notes
                .iter()
                .any(|n| n.level == "warning" && n.message.contains("cdn.example.org")),
            "expected external URL warning for .mjs: {notes:?}"
        );

        // 2. Browser navigation patterns (each detected individually)
        for (file, snippet, expected) in [
            ("app.js", "window.open('/out');", "window.open"),
            ("app.js", "location.href = '/out';", "location.href"),
            ("app.mjs", "window.location.href='/out';", "location.href"),
            ("app.js", "location.assign('/out');", "location.assign"),
            ("app.js", "location.replace('/out');", "location.replace"),
            ("app.js", "document.location = '/out';", "document.location"),
            (
                "index.html",
                "<META HTTP-EQUIV='Refresh' CONTENT='0;url=/out'>",
                "refresh",
            ),
            (
                "index.html",
                "<meta http-equiv=\"refresh\" content=\"0;url=/out\">",
                "refresh",
            ),
        ] {
            let mut f = Files::new();
            f.insert(file.into(), snippet.as_bytes().to_vec());
            let notes = review(&m, &f);
            assert!(
                notes
                    .iter()
                    .any(|n| n.level == "warning" && n.message.contains(expected)),
                "expected navigation warning ({expected}) for `{snippet}`, got: {notes:?}"
            );
        }

        // 3. Dynamic code execution in pages (.html, .js, .mjs) AND handlers
        for (file, snippet) in [
            ("index.html", "<script>eval('1+1')</script>"),
            ("page.js", "const fn = new Function('return 42');"),
            ("mod.mjs", "const fn = Function('x', 'return x');"),
            ("handlers/run.js", "function run() { return eval('2'); }"),
        ] {
            let mut f = Files::new();
            f.insert(file.into(), snippet.as_bytes().to_vec());
            let notes = review(&m, &f);
            assert!(
                notes
                    .iter()
                    .any(|n| n.level == "warning" && n.message.contains("dynamically")),
                "expected dynamic exec warning for `{file}`: `{snippet}`, got: {notes:?}"
            );
        }

        // 4. Minified / opaque scripts: avg line > 500, single line > 2000, base64+eval
        let avg_long = format!("const a = '{}';", "x".repeat(600));
        let mut f_avg = Files::new();
        f_avg.insert("bundle.js".into(), avg_long.into_bytes());
        let notes = review(&m, &f_avg);
        assert!(
            notes.iter().any(|n| n.level == "warning"
                && n.message
                    .contains("Contains minified or hard-to-read script code")),
            "expected minified warning for >500 avg line: {notes:?}"
        );

        let mut many_lines = vec!["const x = 1;".to_string(); 50];
        many_lines.push(format!("const blob = '{}';", "y".repeat(2100)));
        let mut f_single = Files::new();
        f_single.insert("page.mjs".into(), many_lines.join("\n").into_bytes());
        let notes = review(&m, &f_single);
        assert!(
            notes.iter().any(|n| n.level == "warning"
                && n.message
                    .contains("Contains minified or hard-to-read script code")),
            "expected minified warning for >2000 single line: {notes:?}"
        );

        let mut f_b64 = Files::new();
        f_b64.insert(
            "sneaky.js".into(),
            b"const s = atob('YWxlcnQoMSk=');\neval(s);\n".to_vec(),
        );
        let notes = review(&m, &f_b64);
        assert!(
            notes.iter().any(|n| n.level == "warning"
                && n.message
                    .contains("Contains minified or hard-to-read script code")),
            "expected obfuscation warning for atob+eval: {notes:?}"
        );
    }

    #[test]
    fn static_security_scanner_has_zero_false_positives_on_clean_code_and_examples() {
        let m = simple_manifest(&["items:read"]);
        let mut clean = Files::new();
        clean.insert(
            "index.html".into(),
            br#"<!doctype html>
<html>
  <body>
    <svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 24 24">
      <circle cx="12" cy="12" r="10" />
    </svg>
    <p>Local dev: http://localhost:8787 and http://127.0.0.1:8787</p>
    <p>W3C link: https://www.w3.org/2000/svg</p>
  </body>
</html>"#
                .to_vec(),
        );
        clean.insert(
            "app.js".into(),
            br#"
function myFunction(x) { return x + 1; }
function renderFunction(v) { return myFunction(v); }
function retrieval(id) { return id; }
const dynamicUrl = `https://${host}/api`;
if (location.href === '/home') {
  renderFunction(retrieval(1));
}
"#
            .to_vec(),
        );
        let notes = review(&m, &clean);
        let warnings: Vec<&Note> = notes.iter().filter(|n| n.level == "warning").collect();
        assert!(
            warnings.is_empty(),
            "expected 0 warnings on clean SVG/localhost/template/myFunction code, got: {warnings:?}"
        );

        // Verify ALL bundled examples/* produce ZERO warnings and pass registry policy!
        let mut by_app: BTreeMap<&str, Files> = BTreeMap::new();
        for &(app_id, path, content) in crate::examples::EXAMPLES {
            by_app
                .entry(app_id)
                .or_default()
                .insert(path.to_string(), content.as_bytes().to_vec());
        }
        assert_eq!(by_app.len(), 5, "expected all 5 bundled examples");
        for (app_id, files) in by_app {
            let manifest = Manifest::parse(files.get("manifest.json").unwrap()).unwrap();
            manifest.validate(&files).unwrap();
            validate_registry_policy(&manifest)
                .unwrap_or_else(|e| panic!("example {app_id} failed registry policy: {e}"));
            let notes = review(&manifest, &files);
            let warnings: Vec<&Note> = notes.iter().filter(|n| n.level == "warning").collect();
            assert!(
                warnings.is_empty(),
                "example {app_id} must produce 0 warnings, got: {warnings:?}"
            );
            assert_eq!(bundle_sha256(&files), crate::app::bundle_digest(&files));
        }
    }

    #[test]
    fn bundle_sha256_matches_app_bundle_digest() {
        let mut files = Files::new();
        files.insert("manifest.json".into(), br#"{"id":"x"}"#.to_vec());
        files.insert("index.html".into(), b"<h1>Hello</h1>".to_vec());
        let h = bundle_sha256(&files);
        assert_eq!(h.len(), 64);
        assert_eq!(h, crate::app::bundle_digest(&files));
    }

    #[test]
    fn validate_registry_policy_enforces_ceilings() {
        let good = simple_manifest(&[
            "grocery_items:write",
            "receipts:extend",
            "events:read",
            "people:read",
            "blobs:read",
            "blobs:write",
        ]);
        validate_registry_policy(&good).unwrap();

        for forbidden in [
            "*:*",
            "*:read",
            "*:write",
            "*:extend",
            "receipts:*",
            "people:write",
            "proposals:read",
            "proposals:write",
            "sandboxes:write",
            "backups:read",
            "backups:write",
            "admin:write",
            "apps:write",
            "bindings:write",
            "homestead:write",
            "invites:write",
            "members:write",
            "oauth:write",
            "settings:write",
            "sessions:read",
            "steward:write",
            "system:write",
            "types:write",
            "tokens:write",
            "audit:read",
            "changes:read",
            "links:write",
            "surfaces:write",
            "badscope",
        ] {
            let m = simple_manifest(&[forbidden]);
            assert!(
                validate_registry_policy(&m).is_err(),
                "expected validate_registry_policy to reject `{forbidden}`"
            );
        }
    }

    #[test]
    fn review_source_checks_builtin_sources_and_flags_risky_ones() {
        // All built-in sources pass Steward review with 0 warnings.
        for id in ["folder-watcher", "gmail", "quick-drop"] {
            let files = crate::examples::source_example_files(id).unwrap();
            let manifest = crate::ingest::parse_and_validate_source_bundle(&files).unwrap();
            let notes = review_source(&manifest, &files);
            let warnings: Vec<&Note> = notes.iter().filter(|n| n.level == "warning").collect();
            assert!(
                warnings.is_empty(),
                "built-in source {id} should have 0 warnings, got: {warnings:?}"
            );
        }

        // Dynamic code execution in a source handler triggers a warning.
        let mut risky = Files::new();
        risky.insert(
            "manifest.json".into(),
            br#"{
                "manifest_version": 1,
                "kind": "source",
                "id": "risky-src",
                "display_name": "Risky",
                "version": "1.0.0",
                "description": "Test",
                "emits": ["file"],
                "triggers": [{ "kind": "schedule", "cron": "0 * * * *", "handler": "handlers/sync.js" }],
                "capabilities": { "network": { "allow": ["api.example.com"] } }
            }"#
            .to_vec(),
        );
        risky.insert(
            "handlers/sync.js".into(),
            b"function sync() { return eval('1+1'); }".to_vec(),
        );
        let manifest = crate::ingest::parse_and_validate_source_bundle(&risky).unwrap();
        let notes = review_source(&manifest, &risky);
        assert!(
            notes.iter().any(|n| n.level == "warning"),
            "expected warning for eval() in source handler: {notes:?}"
        );
    }

    #[test]
    fn near_duplicate_documents_detected_and_preserve_alternate_files() {
        let store = Store::open_in_memory().unwrap();
        let docs: Collection = serde_json::from_value(json!({
            "name": "documents",
            "type_name": "document",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "file", "kind": "reference", "collection": "blobs", "required": true},
                {"name": "merchant_or_org", "kind": "string"},
                {"name": "document_date", "kind": "timestamp"},
                {"name": "amount", "kind": "number"}
            ]
        }))
        .unwrap();
        store.register_collection(&docs, "people/alex").unwrap();
        let b1 = store
            .put_blob(b"%PDF-1.4 email", "application/pdf", "household", "people/alex")
            .unwrap();
        let b2 = store
            .put_blob(b"%PDF-1.4 scan", "application/pdf", "household", "people/alex")
            .unwrap();

        store
            .create(
                "documents",
                Some("doc-email"),
                json!({
                    "title": "CVS Receipt (Email)",
                    "file": b1.path,
                    "merchant_or_org": "CVS Pharmacy",
                    "document_date": "2026-04-10T12:00:00Z",
                    "amount": 42.50
                }),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "documents",
                Some("doc-scan"),
                json!({
                    "title": "CVS Receipt (Paper Scan)",
                    "file": b2.path,
                    "merchant_or_org": "cvs pharmacy",
                    "document_date": "2026-04-10T18:00:00Z",
                    "amount": 42.50
                }),
                "people/alex",
            )
            .unwrap();

        let dups = find_duplicates(&store, 10).unwrap();
        assert_eq!(dups.len(), 1, "expected 1 near-duplicate document pair");
        assert_eq!(dups[0].keep.id, "doc-email");
        assert_eq!(dups[0].drop.id, "doc-scan");

        let changes = merge_changes(&store, &dups[0]).unwrap();
        let Change::Update { patch, .. } = &changes[0] else {
            panic!("expected update change");
        };
        assert_eq!(
            patch["ext"]["steward"]["alternate_files"],
            json!([b2.path]),
            "alternate file blob must be preserved on merge"
        );
    }
}

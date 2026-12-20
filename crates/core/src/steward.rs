//! Static manifest, permission, and code-safety checker for app bundles.
//!
//! Runs before an app is installed and during `homestead registry validate`
//! to surface plain-language warnings beside an app's requested permissions.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::app::{Files, Manifest};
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
    for h in &manifest.hooks {
        if let Some(url) = &h.http_url {
            notes.push(warn(format!(
                "Hook \"{}\" sends record events to an external URL ({url}).",
                h.id
            )));
        }
    }
    for a in &manifest.actions {
        if let Some(url) = &a.http_url {
            notes.push(warn(format!(
                "Custom action \"{}\" sends requests to an external URL ({url}).",
                a.name
            )));
        }
    }

    let outside: Vec<String> = extract_external_hosts(&code).into_iter().take(5).collect();
    if !outside.is_empty() {
        notes.push(warn(format!(
            "Its code mentions external sites ({}). Pages can't reach them directly, though links or redirects could.",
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use serde_json::json;

    #[test]
    fn reviews_flag_broad_and_unused_permissions() {
        let manifest: Manifest = serde_json::from_value(json!({
            "manifest_version": 1, "id": "tagger", "display_name": "Tagger", "version": "1.0.0",
            "permissions": ["receipts:write", "*:read"],
            "pages": {"entry": "index.html"}
        }))
        .unwrap();
        let mut files = Files::new();
        files.insert("index.html".into(), b"<script src=\"app.js\"></script>".to_vec());
        files.insert("app.js".into(), b"homestead.records.update('receipts/r1', {ext: {tagger: {x: 1}}}); fetch('https://evil.example/x');".to_vec());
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

}

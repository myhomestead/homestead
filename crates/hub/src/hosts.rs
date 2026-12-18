//! What a request's `Host` names: the hub, one app's pages, or an app's
//! pages in a sandbox preview.
//!
//! Two schemes, so certificates can cover them:
//!
//! | | Nested (default) | Flat (Cloudflare) |
//! | --- | --- | --- |
//! | Hub | `localhost:8787` | `ellis.example.com` |
//! | App | `chores.apps.localhost:8787` | `chores--ellis.example.com` |
//! | Preview | `chores--sb1.apps.localhost:8787` | `chores--sb1--ellis.example.com` |
//!
//! Cloudflare's free certificates cover one level below the domain, so the
//! flat scheme keeps every name there. Hub names can't contain `--`, so the
//! two never collide. Both are always understood; the hub's own setting
//! decides which it hands out.

#[derive(Debug, PartialEq, Eq)]
pub enum Host<'a> {
    Hub,
    App(&'a str),
    Preview { app: &'a str, sandbox: &'a str },
}

pub fn classify(host: &str) -> Host<'_> {
    let Some((label, rest)) = host.split_once('.') else {
        return Host::Hub;
    };
    let parts: Vec<&str> = label.split("--").collect();
    let nested = rest.starts_with("apps.");
    match (nested, parts.as_slice()) {
        (true, [app]) if !app.is_empty() => Host::App(app),
        (true, [app, sandbox]) | (false, [app, sandbox, _])
            if !app.is_empty() && !sandbox.is_empty() =>
        {
            Host::Preview { app, sandbox }
        }
        (false, [app, _]) if !app.is_empty() => Host::App(app),
        _ => Host::Hub,
    }
}

/// The origin for an app's pages, given the hub's origin.
pub fn app_origin(hub_origin: &str, app: &str, sandbox: Option<&str>, flat: bool) -> String {
    let (scheme, rest) = hub_origin.split_once("://").unwrap_or(("http", hub_origin));
    let host = rest.split('/').next().unwrap_or(rest);
    let label = match sandbox {
        Some(sid) => format!("{app}--{sid}"),
        None => app.to_string(),
    };
    if flat {
        format!("{scheme}://{label}--{host}")
    } else {
        format!("{scheme}://{label}.apps.{host}")
    }
}

/// Normalizes a `Host` or `:authority` value by stripping an optional `:port`,
/// trimming any trailing DNS dot, and lowercasing ASCII. Returns `None` for
/// empty, whitespace-containing, or syntactically invalid host/port values.
pub fn strip_port(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'/' | b'\\' | b'@' | b'?' | b'#'))
    {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (ipv6, tail) = rest.split_once(']')?;
        if ipv6.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        if !tail.is_empty() {
            let port = tail.strip_prefix(':')?;
            if port.is_empty() || port.parse::<u16>().is_err() {
                return None;
            }
        }
        return Some(format!("[{}]", ipv6.to_ascii_lowercase()));
    }
    let host = match trimmed.rsplit_once(':') {
        Some((h, p)) => {
            if h.contains(':') || p.is_empty() || p.parse::<u16>().is_err() {
                return None;
            }
            h
        }
        None => trimmed,
    };
    let clean = host.trim_end_matches('.').to_ascii_lowercase();
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

/// Validates a multi-label DNS domain name (e.g. `example.com`, `front.example`).
/// Rejects URL metacharacters, whitespace, control bytes, empty labels, and IPs.
pub fn valid_dns_domain(raw: &str) -> bool {
    let d = raw.trim().trim_end_matches('.');
    if d.is_empty() || d.len() > 253 || !d.contains('.') {
        return false;
    }
    if d.parse::<std::net::IpAddr>().is_ok() {
        return false;
    }
    d.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Returns `true` if `label` is a valid single DNS label for an app or
/// `<app>--<sandbox>` preview host (lowercase ASCII letters, digits, hyphens).
fn valid_app_host_label(label: &str) -> bool {
    if label.is_empty() || label.len() > 63 || label.starts_with('-') || label.ends_with('-') {
        return false;
    }
    if !label
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return false;
    }
    let parts: Vec<&str> = label.split("--").collect();
    matches!(parts.as_slice(), [a] | [a, _] if !a.is_empty())
        && parts.iter().all(|p| !p.is_empty())
}

/// Returns `true` when `bare` (already port-stripped lowercase) is `base`,
/// `<app>.apps.<base>`, `<app>--<sb>.apps.<base>`, `<app>--<base>`, or
/// `<app>--<sb>--<base>`.
pub fn matches_origin_host(bare: &str, base: &str) -> bool {
    let base = base.trim_end_matches('.').to_ascii_lowercase();
    if base.is_empty() {
        return false;
    }
    if bare == base {
        return true;
    }
    if let Some(prefix) = bare.strip_suffix(&format!(".apps.{base}")) {
        return valid_app_host_label(prefix);
    }
    if let Some(prefix) = bare.strip_suffix(&format!("--{base}")) {
        return valid_app_host_label(prefix);
    }
    false
}

/// Extracts the bare lowercase host from an origin URL like `https://ellis.example.com:8443/x`.
pub fn host_from_origin(origin: &str) -> Option<String> {
    let rest = origin
        .trim()
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(origin.trim());
    let authority = rest.split('/').next().unwrap_or("");
    strip_port(authority)
}

/// Returns `true` if `raw_host` is an allowed `Host` header for direct
/// local/LAN traffic to `hub`, defending against DNS rebinding attacks.
pub fn allowed_local_host(hub: &crate::Hub, raw_host: &str) -> bool {
    let Some(bare) = strip_port(raw_host) else {
        return false;
    };
    if matches!(bare.as_str(), "localhost" | "127.0.0.1" | "[::1]") {
        return true;
    }
    if let Some(prefix) = bare.strip_suffix(".apps.localhost") {
        if valid_app_host_label(prefix) {
            return true;
        }
    }
    if hub.is_sandbox() {
        if let Some(prefix) = bare.strip_suffix(".apps.sandbox") {
            if valid_app_host_label(prefix) {
                return true;
            }
        }
    }
    if let Some(origin_host) = host_from_origin(&hub.origin()) {
        if matches_origin_host(&bare, &origin_host) {
            return true;
        }
    }
    if let Some(lan_ip) = hub.lan_ip() {
        if bare == lan_ip.to_ascii_lowercase() {
            return true;
        }
    }
    let mdns = crate::lan::mdns_host(hub);
    if matches_origin_host(&bare, &mdns) {
        return true;
    }
    if let Ok(Some(fd)) = crate::frontdoor::Settings::load(hub) {
        if matches_origin_host(&bare, &fd.host()) {
            return true;
        }
    }
    if let Ok(Some(ts)) = hub.store.setting("tailscale_origin") {
        if let Some(ts_host) = host_from_origin(&ts) {
            if matches_origin_host(&bare, &ts_host) {
                return true;
            }
        }
    }
    false
}

/// Returns `true` if a raw URI path contains percent-encoded path or method
/// delimiters (`%3A`, `%2F`, `%5C`, `%2E`, `%00`), which can otherwise create
/// security-policy mismatches between raw-path middleware and decoded Axum routes.
pub fn has_encoded_path_delimiter(raw_path: &str) -> bool {
    let b = raw_path.as_bytes();
    let mut i = 0;
    while i + 2 < b.len() {
        if b[i] == b'%' {
            if let Ok(hex) = std::str::from_utf8(&b[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    if matches!(val, b':' | b'/' | b'\\' | b'.' | 0) {
                        return true;
                    }
                }
            }
        }
        i += 1;
    }
    false
}

/// Percent-decodes a URI path for defense-in-depth policy inspection.
pub fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_schemes() {
        assert_eq!(classify("localhost:8787"), Host::Hub);
        assert_eq!(classify("ellis.example.com"), Host::Hub);
        assert_eq!(classify("chores.apps.localhost:8787"), Host::App("chores"));
        assert_eq!(
            classify("chores--sb1.apps.localhost:8787"),
            Host::Preview {
                app: "chores",
                sandbox: "sb1"
            }
        );
        assert_eq!(classify("chores--ellis.example.com"), Host::App("chores"));
        assert_eq!(
            classify("chores--sb1--ellis.example.com"),
            Host::Preview {
                app: "chores",
                sandbox: "sb1"
            }
        );
        assert_eq!(classify("--ellis.example.com"), Host::Hub);
        assert_eq!(classify("a--b--c--d.example.com"), Host::Hub);
        assert_eq!(
            app_origin("https://ellis.example.com", "chores", None, true),
            "https://chores--ellis.example.com"
        );
        assert_eq!(
            app_origin("https://ellis.example.com", "chores", Some("sb1"), true),
            "https://chores--sb1--ellis.example.com"
        );
        assert_eq!(
            app_origin("http://localhost:8787", "chores", None, false),
            "http://chores.apps.localhost:8787"
        );
    }
}

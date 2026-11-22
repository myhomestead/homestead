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

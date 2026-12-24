use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    pub hub: String,
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("HOMESTEAD_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config").join("homestead"))
        })
        .or_else(|| std::env::var_os("APPDATA").map(|h| PathBuf::from(h).join("homestead")))
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(|h| PathBuf::from(h).join(".config").join("homestead"))
        })
        .unwrap_or_else(|| PathBuf::from(".homestead"));
    base.join("config.json")
}

pub fn load_config() -> Result<Config> {
    let path = config_path();
    let text = std::fs::read_to_string(&path)
        .map_err(|_| "not logged in; run `homestead login --hub <url> --token <token>`".to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("{} is broken: {e}", path.display()))
}

pub fn save_config(c: &Config) -> Result<PathBuf> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(c).expect("json"))
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(path)
}

pub struct Client {
    pub base: String,
    token: String,
    agent: ureq::Agent,
}

impl Client {
    pub fn from_config(c: Config) -> Client {
        Client {
            base: c.hub.trim_end_matches('/').to_string(),
            token: c.token,
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(60))
                .build(),
        }
    }

    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
        let url = format!("{}/{}", self.base, path.trim_start_matches('/'));
        let req = self
            .agent
            .request(method, &url)
            .set("authorization", &format!("Bearer {}", self.token));
        let res = match body {
            Some(b) => req.send_json(b),
            None => req.call(),
        };
        match res {
            Ok(resp) => resp
                .into_json::<Value>()
                .map_err(|e| format!("invalid JSON response: {e}")),
            Err(ureq::Error::Status(code, resp)) => {
                let text = resp.into_string().unwrap_or_default();
                let detail = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get("detail").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or(text);
                Err(format!("HTTP {code}: {detail}"))
            }
            Err(ureq::Error::Transport(e)) => Err(format!("could not reach {}: {e}", self.base)),
        }
    }

    pub fn call_text(&self, method: &str, path: &str) -> Result<String> {
        let url = format!("{}/{}", self.base, path.trim_start_matches('/'));
        let res = self
            .agent
            .request(method, &url)
            .set("authorization", &format!("Bearer {}", self.token))
            .call();
        match res {
            Ok(resp) => resp
                .into_string()
                .map_err(|e| format!("failed to read response: {e}")),
            Err(ureq::Error::Status(code, resp)) => {
                let text = resp.into_string().unwrap_or_default();
                let detail = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get("detail").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or(text);
                Err(format!("HTTP {code}: {detail}"))
            }
            Err(ureq::Error::Transport(e)) => Err(format!("could not reach {}: {e}", self.base)),
        }
    }
}

pub fn encode_query_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn list_collections(client: &Client) -> Result<Value> {
    client.call("GET", "v1/types", None)
}

pub fn query_collection(
    client: &Client,
    collection: &str,
    parent: Option<&str>,
    filter: Option<&str>,
    order_by: Option<&str>,
    limit: usize,
) -> Result<Value> {
    let mut q = vec![format!("max_page_size={limit}")];
    if let Some(f) = filter.map(str::trim).filter(|v| !v.is_empty()) {
        q.push(format!("filter={}", encode_query_value(f)));
    }
    if let Some(o) = order_by.map(str::trim).filter(|v| !v.is_empty()) {
        q.push(format!("order_by={}", encode_query_value(o)));
    }
    let endpoint = match parent.map(str::trim).filter(|v| !v.is_empty()) {
        Some(p) => {
            let leaf = collection.rsplit('/').next().unwrap_or(collection);
            format!("{}/{leaf}", p.trim_matches('/'))
        }
        None => collection.trim_matches('/').to_string(),
    };
    client.call("GET", &format!("v1/{endpoint}?{}", q.join("&")), None)
}

#[derive(Default)]
pub struct SearchRecordsParams<'a> {
    pub collection: Option<&'a str>,
    pub filter: Option<&'a str>,
    pub mode: Option<&'a str>,
    pub fields: Option<&'a str>,
    pub recency_boost: bool,
    pub limit: usize,
}

pub fn search_records_with_params(
    client: &Client,
    query: &str,
    params: &SearchRecordsParams<'_>,
) -> Result<Value> {
    let mut path = format!(
        "v1/search?q={}&max_page_size={}",
        encode_query_value(query),
        params.limit
    );
    if let Some(c) = params.collection.map(str::trim).filter(|v| !v.is_empty()) {
        path.push_str(&format!("&collection={}", encode_query_value(c)));
    }
    if let Some(f) = params.filter.map(str::trim).filter(|v| !v.is_empty()) {
        path.push_str(&format!("&filter={}", encode_query_value(f)));
    }
    if let Some(m) = params.mode.map(str::trim).filter(|v| !v.is_empty()) {
        path.push_str(&format!("&mode={}", encode_query_value(m)));
    }
    if let Some(fields) = params.fields.map(str::trim).filter(|v| !v.is_empty()) {
        path.push_str(&format!("&fields={}", encode_query_value(fields)));
    }
    if params.recency_boost {
        path.push_str("&recency_boost=true");
    }
    client.call("GET", &path, None)
}

pub fn reindex_search(client: &Client, collection: Option<&str>, force: bool) -> Result<Value> {
    let mut body = serde_json::Map::new();
    if let Some(c) = collection.map(str::trim).filter(|v| !v.is_empty()) {
        body.insert("collection".into(), Value::String(c.to_string()));
    }
    if force {
        body.insert("force".into(), Value::Bool(true));
    }
    client.call("POST", "v1/search:reindex", Some(&Value::Object(body)))
}

pub fn undo_app_changes(client: &Client, app_id: &str, since: Option<&str>) -> Result<Value> {
    let id = app_id.strip_prefix("apps/").unwrap_or(app_id);
    let mut body = json!({});
    if let Some(s) = since {
        body["since"] = json!(s);
    }
    client.call("POST", &format!("v1/apps/{id}:undoChanges"), Some(&body))
}

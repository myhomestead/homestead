//! `homestead`: make, try and ship Homestead apps from a folder.
//!
//! ```text
//! homestead login --hub http://localhost:8787               sign in through your Homestead
//! homestead login --hub … --token hsa_…                      or save a token
//! homestead new chores                                         start an app folder
//! homestead validate [dir]                                     check it, offline
//! homestead dev [dir]                                          run it in a sandbox, reinstalling on save
//! homestead run <handler> [dir] [--input JSON]                 run a handler in the dev sandbox
//! homestead deploy [dir] [--yes]                               install it (admins) or propose it
//! ```
//!
//! These are the same steps the MCP tools give agents, for people who'd
//! rather type.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use base64::Engine;
use homestead_core::app::{Files, Manifest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub mod oauth;
pub mod registry;

pub type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    pub hub: String,
    pub token: String,
    /// Set when signed in through the browser: lets the CLI renew the
    /// hour-long access token without asking again.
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
        .unwrap_or_else(|| PathBuf::from(".homestead"));
    base.join("config.json")
}

pub fn load_config() -> Result<Config> {
    let path = config_path();
    let text = std::fs::read_to_string(&path)
        .map_err(|_| "not logged in; run `homestead login --hub <url>`".to_string())?;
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

/// A small client for the hub's API.
pub struct Client {
    pub base: String,
    token: std::sync::Mutex<String>,
    agent: ureq::Agent,
    /// When signed in through the browser, how to renew the token.
    renew: Option<std::sync::Mutex<Config>>,
}

impl Client {
    pub fn new(hub: &str, token: &str) -> Client {
        Client {
            base: hub.trim_end_matches('/').to_string(),
            token: std::sync::Mutex::new(token.to_string()),
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(60))
                .build(),
            renew: None,
        }
    }

    /// A client for saved settings. If they came from signing in, an
    /// expired access token is renewed (and saved) on the first 401.
    pub fn from_config(c: Config) -> Client {
        let mut client = Client::new(&c.hub, &c.token);
        if c.refresh_token.is_some() {
            client.renew = Some(std::sync::Mutex::new(c));
        }
        client
    }

    pub fn with_base(&self, base: String, token: String) -> Client {
        Client {
            base,
            token: std::sync::Mutex::new(token),
            agent: self.agent.clone(),
            renew: None,
        }
    }

    /// Calls `{base}/{path}` and returns the JSON body, or the problem's detail.
    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
        match self.send(method, path, body) {
            Err(ureq::Error::Status(401, _)) if self.renew.is_some() => {
                let renew = self.renew.as_ref().expect("checked");
                let mut c = renew.lock().unwrap_or_else(|e| e.into_inner());
                oauth::refresh(&mut c)?;
                save_config(&c)?;
                *self.token.lock().unwrap_or_else(|e| e.into_inner()) = c.token.clone();
                drop(c);
                self.finish(self.send(method, path, body))
            }
            res => self.finish(res),
        }
    }

    #[allow(clippy::result_large_err)]
    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> std::result::Result<ureq::Response, ureq::Error> {
        let url = format!("{}/{}", self.base, path.trim_start_matches('/'));
        let token = self.token.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let req = self
            .agent
            .request(method, &url)
            .set("authorization", &format!("Bearer {token}"));
        match body {
            Some(b) => req.send_json(b.clone()),
            None => req.call(),
        }
    }

    #[allow(clippy::result_large_err)]
    fn finish(&self, res: std::result::Result<ureq::Response, ureq::Error>) -> Result<Value> {
        match res {
            Ok(r) => r.into_json().map_err(|e| e.to_string()),
            Err(ureq::Error::Status(code, r)) => {
                let v: Value = r.into_json().unwrap_or(Value::Null);
                Err(format!(
                    "{code}: {}",
                    v["detail"]
                        .as_str()
                        .or(v["title"].as_str())
                        .unwrap_or("request failed")
                ))
            }
            Err(e) => Err(format!("can't reach {}: {e}", self.base)),
        }
    }
}

/// Never part of a bundle: tooling, and notes for agents, which stay on the
/// builder's computer.
const SKIP: &[&str] = &[
    ".git",
    "node_modules",
    ".homestead",
    ".homestead-dev.json",
    ".DS_Store",
    "AGENTS.md",
    "CLAUDE.md",
    ".agents",
    ".claude",
    ".mcp.json",
    "tsconfig.json",
];

/// Reads an app folder into bundle files.
pub fn read_bundle(dir: &Path) -> Result<Files> {
    fn walk(root: &Path, dir: &Path, out: &mut Files) -> Result<()> {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .map_err(|e| format!("can't read {}: {e}", dir.display()))?
            .filter_map(|e| e.ok())
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().to_string();
            if SKIP.contains(&name.as_str()) || name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out)?;
            } else {
                let rel = path
                    .strip_prefix(root)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, std::fs::read(&path).map_err(|e| e.to_string())?);
            }
        }
        Ok(())
    }
    let mut files = Files::new();
    walk(dir, dir, &mut files)?;
    if !files.contains_key("manifest.json") {
        return Err(format!(
            "{} has no manifest.json; start one with `homestead new <id>`",
            dir.display()
        ));
    }
    Ok(files)
}

/// Checks a bundle without a hub. Returns the permission list.
pub fn validate(files: &Files) -> Result<Vec<String>> {
    let raw = files
        .get("manifest.json")
        .ok_or_else(|| "bundle needs a manifest.json".to_string())?;
    let parsed: Value = serde_json::from_slice(raw).map_err(|e| format!("manifest.json: {e}"))?;
    if parsed.get("kind").and_then(Value::as_str) == Some("source") {
        let src = homestead_core::ingest::parse_and_validate_source_bundle(files)
            .map_err(|e| e.to_string())?;
        return Ok(src.capability_summary());
    }
    let manifest = Manifest::parse(raw).map_err(|e| e.to_string())?;
    manifest.validate(files).map_err(|e| e.to_string())?;
    Ok(manifest.permission_summary())
}

pub fn encode(files: &Files) -> Value {
    let enc = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let map: serde_json::Map<String, Value> = files
        .iter()
        .map(|(k, v)| (k.clone(), enc(v).into()))
        .collect();
    json!({"files": map})
}

/// The bundle with its version replaced, for repeated dev installs.
pub fn with_version(files: &Files, version: &str) -> Result<Files> {
    let mut manifest: Value =
        serde_json::from_slice(&files["manifest.json"]).map_err(|e| e.to_string())?;
    manifest["version"] = version.into();
    let mut out = files.clone();
    out.insert(
        "manifest.json".into(),
        serde_json::to_vec_pretty(&manifest).expect("json"),
    );
    Ok(out)
}

/// Writes a starter app into `dir/<id>`.
const GUIDE: &str = include_str!("../../../docs/building.md");

/// A section of the building guide, from its heading to the next one.
fn guide_section(heading: &str) -> &'static str {
    let Some(start) = GUIDE.find(heading) else {
        return "";
    };
    let rest = &GUIDE[start..];
    let end = rest[heading.len()..]
        .find("\n## ")
        .map_or(rest.len(), |i| i + heading.len() + 1);
    rest[..end].trim_end()
}

/// `AGENTS.md` for an app folder: how to build and ship this app with the
/// `homestead` CLI, for Claude Code, Codex, Cursor and other agents that
/// read it. `CLAUDE.md` points at it.
pub fn agents_md(id: &str, name: &str) -> String {
    format!(
        r#"# {name}: a Homestead app

This folder is a Homestead app (`{id}`): a small app for one family, running
on their Homestead at home. `manifest.json` says what it is and what it may
do; the other files are its pages and handlers.

## How to work on it

1. `homestead dev` installs this folder into a sandbox (a practice copy with
   sample data) and reinstalls on every save. It prints a preview link.
2. `homestead run <handler>` runs a handler there and prints its logs and
   result. Run every handler after a change.
3. `homestead validate` prints the permission list an admin will read and
   the steward's notes. Fix every warning.
4. Show the person the preview and the permission list in plain words.
5. `homestead deploy` proposes the install; an admin approves it in their
   console. Raise `version` in `manifest.json` for each new version.

If the Homestead's MCP server is connected (`homestead`), its `read_docs`
tool has the full guide and reference, and `get_example` has working
example apps.

{rules}

{patterns}
"#,
        rules = guide_section("## Rules that save you a rejected proposal"),
        patterns = guide_section("## Patterns"),
    )
}

/// Scaffolds a starter one-way Source plugin bundle (`kind: "source"`).
pub fn new_source(dir: &Path, id: &str) -> Result<PathBuf> {
    homestead_core::ids::validate(id).map_err(|e| e.to_string())?;
    let root = dir.join(id);
    if root.exists() {
        return Err(format!("{} already exists", root.display()));
    }
    let display_name = id
        .split('-')
        .map(|part| {
            let mut ch = part.chars();
            match ch.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().collect::<String>() + ch.as_str(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    std::fs::create_dir_all(root.join("handlers")).map_err(|e| e.to_string())?;
    let manifest = json!({
        "manifest_version": 1,
        "kind": "source",
        "id": id,
        "display_name": display_name,
        "version": "0.1.0",
        "description": "One-way ingestion source plugin.",
        "capabilities": {
            "network": { "allow": ["api.example.com"] },
            "auth": {
                "kind": "api_key",
                "inject": { "header": "Authorization", "prefix": "Bearer " }
            }
        },
        "config": [
            { "name": "query", "kind": "string", "label": "Filter query", "default": "" }
        ],
        "emits": ["file"],
        "triggers": [
            { "kind": "schedule", "every": "15m", "handler": "handlers/sync.js" }
        ]
    });
    std::fs::write(
        root.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap() + "\n",
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        root.join("handlers/sync.js"),
        r#"// One-way source handler. Never sees raw secrets or household records.
function run(event) {
  const cfg = (event && event.config) || {};
  const state = homestead.state.get() || {};
  const res = homestead.net.fetch("https://api.example.com/items", {
    query: cfg.query ? { q: cfg.query } : undefined,
  });
  if (!res.ok) {
    throw new Error(`API request failed with HTTP ${res.status}`);
  }
  const data = res.json();
  for (const row of data.items || []) {
    homestead.ingest.emit({
      external_id: `${row.id}`,
      kind: "file",
      title: row.title || "Item",
      text: row.text || "",
      data: row,
    });
  }
  if (data.next_cursor && event.type !== "preview") {
    homestead.state.update({ cursor: data.next_cursor });
  }
  homestead.log(`Synced with cursor ${state.cursor || "(initial)"}`);
}
"#,
    )
    .map_err(|e| e.to_string())?;
    Ok(root)
}

/// Makes a new app folder from one of the built-in examples, renamed to `id`.
pub fn new_from_example(dir: &Path, id: &str, example: &str) -> Result<PathBuf> {
    homestead_core::ids::validate(id).map_err(|e| e.to_string())?;
    let files: Vec<_> = homestead_core::examples::EXAMPLES
        .iter()
        .filter(|(app, _, _)| *app == example)
        .collect();
    if files.is_empty() {
        let mut names: Vec<&str> = homestead_core::examples::EXAMPLES
            .iter()
            .map(|(a, _, _)| *a)
            .collect();
        names.dedup();
        return Err(format!(
            "no example called {example}; try {}",
            names.join(", ")
        ));
    }
    let root = dir.join(id);
    if root.exists() {
        return Err(format!("{} already exists", root.display()));
    }
    let (old_ns, new_ns) = (example.replace('-', "_"), id.replace('-', "_"));
    for (_, path, text) in files {
        let text = text.replace(example, id).replace(&old_ns, &new_ns);
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().expect("parent")).map_err(|e| e.to_string())?;
        std::fs::write(&p, text).map_err(|e| e.to_string())?;
    }
    let manifest =
        Manifest::parse(&std::fs::read(root.join("manifest.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    write_agent_files(&root, id, &manifest.display_name)?;
    Ok(root)
}

fn write_agent_files(root: &Path, id: &str, name: &str) -> Result<()> {
    std::fs::write(root.join("AGENTS.md"), agents_md(id, name)).map_err(|e| e.to_string())?;
    std::fs::write(root.join("CLAUDE.md"), "@AGENTS.md\n").map_err(|e| e.to_string())
}

pub fn new_app(dir: &Path, id: &str) -> Result<PathBuf> {
    homestead_core::ids::validate(id).map_err(|e| e.to_string())?;
    let root = dir.join(id);
    if root.exists() {
        return Err(format!("{} already exists", root.display()));
    }
    let name: String = id
        .split('-')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ");
    let manifest = json!({
        "manifest_version": 1,
        "id": id,
        "display_name": name,
        "version": "0.1.0",
        "description": "What this app does, in a sentence.",
        "schema_version": 1,
        "collections": [
            {
                "name": "items",
                "type_name": "item",
                "id_prefix": "it",
                "description": format!("Items tracked by {name}"),
                "fields": [
                    {"name": "title", "kind": "string", "required": true},
                    {"name": "done", "kind": "bool"}
                ]
            }
        ],
        "permissions": ["items:write"],
        "pages": {"entry": "index.html"},
        "handlers": [{"id": "hello", "file": "handlers/hello.js"}]
    });
    let files: BTreeMap<&str, String> = BTreeMap::from([
        ("manifest.json", serde_json::to_string_pretty(&manifest).expect("json") + "\n"),
        (
            "index.html",
            format!(
                r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>{name}</title>
  <link rel="stylesheet" href="/_homestead/ui.css">
  <link rel="stylesheet" href="style.css">
</head>
<body>
  <main class="hs-container">
    <h1>{name}</h1>
    <form id="add-form" class="hs-row">
      <input id="title" placeholder="Add an item…" required>
      <button type="submit" class="hs-btn hs-btn-primary">Add</button>
    </form>
    <ul id="items"></ul>
  </main>
  <script type="module" src="app.js"></script>
</body>
</html>
"#
            ),
        ),
        (
            "app.js",
            r#"import { connect } from "/_homestead/sdk.js";

const homestead = await connect();
const list = document.getElementById("items");
const form = document.getElementById("add-form");
const input = document.getElementById("title");

async function render() {
  const { results } = await homestead.records.list("items", { max_page_size: 50 });
  list.replaceChildren(
    ...results.map((record) => {
      const li = document.createElement("li");
      li.textContent = record.title;
      return li;
    }),
  );
}

form.addEventListener("submit", async (e) => {
  e.preventDefault();
  const title = input.value.trim();
  if (!title) return;
  await homestead.records.create("items", { title, done: false });
  input.value = "";
  await render();
});

await render();
"#
            .to_string(),
        ),
        (
            "style.css",
            "main { max-width: 40rem; margin: 2rem auto; padding: 0 1rem; }\n#add-form { display: flex; gap: 0.5rem; margin-bottom: 1rem; }\n#add-form input { flex: 1; }\n".to_string(),
        ),
        (
            "handlers/hello.js",
            r#"// Runs in the hub's sandbox. Try: homestead run hello
function run(event) {
  let { results } = homestead.records.list("items", { max_page_size: 20 });
  if (results.length === 0) {
    const created = homestead.records.create("items", { title: "Hello from Homestead", done: false });
    results = [created];
  }
  homestead.log(`found ${results.length} item(s)`);
  return { event: event.type, items: results.map((item) => item.title) };
}
"#
            .to_string(),
        ),
        (".gitignore", ".homestead-dev.json\n".to_string()),
    ]);
    for (path, content) in files {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().expect("parent")).map_err(|e| e.to_string())?;
        std::fs::write(&p, content).map_err(|e| e.to_string())?;
    }
    write_agent_files(&root, id, &name)?;
    Ok(root)
}

/// Scaffolds a zero-build React + TypeScript + Tailwind/shadcn app using
/// Homestead's built-in TSX bundler and shared UI runtime (`/_homestead/ui-runtime.css`),
/// plus a starter Universal Household Inbox handler.
pub fn new_react_app(dir: &Path, id: &str) -> Result<PathBuf> {
    homestead_core::ids::validate(id).map_err(|e| e.to_string())?;
    let root = dir.join(id);
    if root.exists() {
        return Err(format!("{} already exists", root.display()));
    }
    let name: String = id
        .split('-')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ");
    let manifest = json!({
        "manifest_version": 1,
        "id": id,
        "display_name": name,
        "version": "0.1.0",
        "description": format!("{name} — personal household app built on Homestead."),
        "schema_version": 1,
        "collections": [
            {
                "name": "items",
                "type_name": "item",
                "id_prefix": "it",
                "description": format!("Items tracked by {name}"),
                "fields": [
                    {"name": "title", "kind": "string", "required": true},
                    {"name": "done", "kind": "bool"}
                ]
            }
        ],
        "permissions": ["items:write"],
        "pages": {"entry": "index.html"},
        "handlers": [
            {
                "id": "inbox",
                "file": "handlers/inbox.js",
                "inbox": {
                    "description": format!("Quick notes or items for {name}"),
                    "mime_types": ["text/*"],
                    "examples": ["add a new item"]
                }
            }
        ]
    });
    let files: BTreeMap<&str, String> = BTreeMap::from([
        (
            "manifest.json",
            serde_json::to_string_pretty(&manifest).expect("json") + "\n",
        ),
        (
            "index.html",
            format!(
                r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>{name}</title>
  <link rel="stylesheet" href="/_homestead/ui.css">
  <link rel="stylesheet" href="/_homestead/ui-runtime.css">
</head>
<body>
  <div id="root"></div>
  <script type="module" src="./main.tsx"></script>
</body>
</html>
"#
            ),
        ),
        (
            "main.tsx",
            r#"import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
"#
            .to_string(),
        ),
        (
            "App.tsx",
            format!(
                r#"import {{ useEffect, useState, type FormEvent }} from "react";
import {{ connect }} from "/_homestead/sdk.js";

interface ItemRecord {{
  id: string;
  path: string;
  title: string;
  done?: boolean;
}}

export function App() {{
  const [hs, setHs] = useState<any>(null);
  const [items, setItems] = useState<ItemRecord[]>([]);
  const [draft, setDraft] = useState("");

  const refresh = async (client: any) => {{
    const page = await client.records.list("items", {{ max_page_size: 100 }});
    setItems(page.results || []);
  }};

  useEffect(() => {{
    let stop: (() => void) | null = null;
    connect().then(async (client: any) => {{
      setHs(client);
      await refresh(client);
      stop = client.records.watch("items", () => refresh(client));
    }});
    return () => {{
      if (stop) stop();
    }};
  }}, []);

  const add = async (e: FormEvent) => {{
    e.preventDefault();
    if (!hs || !draft.trim()) return;
    await hs.records.create("items", {{ title: draft.trim(), done: false }});
    setDraft("");
    await refresh(hs);
  }};

  const toggle = async (item: ItemRecord) => {{
    if (!hs) return;
    await hs.records.update(item.path, {{ done: !item.done }});
    await refresh(hs);
  }};

  return (
    <main className="mx-auto max-w-xl p-6 space-y-5">
      <h1 className="text-2xl font-semibold tracking-tight">{name}</h1>
      <form onSubmit={{add}} className="flex gap-2">
        <input
          value={{draft}}
          onChange={{(e) => setDraft(e.target.value)}}
          placeholder="Add an item…"
          className="flex-1 rounded-lg border px-3 py-2 text-sm"
        />
        <button
          type="submit"
          className="rounded-lg bg-primary px-4 py-2 text-sm font-medium text-primary-foreground"
        >
          Add
        </button>
      </form>
      <ul className="divide-y rounded-xl border">
        {{items.map((item) => (
          <li key={{item.id}} className="flex items-center gap-3 px-4 py-3 text-sm">
            <input
              type="checkbox"
              checked={{Boolean(item.done)}}
              onChange={{() => toggle(item)}}
            />
            <span className={{item.done ? "line-through opacity-60" : ""}}>{{item.title}}</span>
          </li>
        ))}}
      </ul>
    </main>
  );
}}
"#
            ),
        ),
        (
            "handlers/inbox.js",
            r#"function run(event) {
  const input = (event && event.input) || {};
  const title = (input.text || input.file_name || "New item").trim();
  if (!title) return { skipped: "empty" };
  return homestead.records.create("items", { title, done: false });
}
"#
            .to_string(),
        ),
        (".gitignore", ".homestead-dev.json\n".to_string()),
    ]);
    for (path, content) in files {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().expect("parent")).map_err(|e| e.to_string())?;
        std::fs::write(&p, content).map_err(|e| e.to_string())?;
    }
    write_agent_files(&root, id, &name)?;
    Ok(root)
}

/// The dev sandbox remembered for a folder.
#[derive(Debug, Serialize, Deserialize)]
pub struct DevState {
    pub sandbox: String,
    pub api_base: String,
    pub token: String,
    pub app: String,
    pub installs: u32,
}

fn dev_state_path(dir: &Path) -> PathBuf {
    dir.join(".homestead-dev.json")
}

pub fn load_dev(dir: &Path) -> Option<DevState> {
    serde_json::from_str(&std::fs::read_to_string(dev_state_path(dir)).ok()?).ok()
}

fn save_dev(dir: &Path, s: &DevState) -> Result<()> {
    std::fs::write(
        dev_state_path(dir),
        serde_json::to_string_pretty(s).expect("json"),
    )
    .map_err(|e| e.to_string())
}

/// Makes (or reuses) a sandbox for the folder and installs the app there.
/// Each install gets the next dev version, so the manifest needn't change.
pub fn dev_install(client: &Client, dir: &Path) -> Result<(DevState, Value)> {
    let files = read_bundle(dir)?;
    validate(&files)?;
    let manifest = Manifest::parse(&files["manifest.json"]).map_err(|e| e.to_string())?;
    let mut state = match load_dev(dir) {
        Some(s)
            if s.app == manifest.id
                && client
                    .with_base(s.api_base.clone(), s.token.clone())
                    .call("GET", "sessions/current", None)
                    .is_ok() =>
        {
            s
        }
        _ => {
            let sb = client.call("POST", "v1/sandboxes", Some(&json!({"copy_apps": true})))?;
            DevState {
                sandbox: sb["id"].as_str().unwrap_or_default().into(),
                api_base: sb["api_base"].as_str().unwrap_or_default().into(),
                token: sb["token"].as_str().unwrap_or_default().into(),
                app: manifest.id.clone(),
                installs: 0,
            }
        }
    };
    state.installs += 1;
    let (major, minor, _) = homestead_core::app::version_key(&manifest.version);
    let version = format!("{major}.{minor}.{}", 1000 + state.installs);
    let sandbox = client.with_base(state.api_base.clone(), state.token.clone());
    let installed = sandbox.call(
        "POST",
        "apps:install",
        Some(&encode(&with_version(&files, &version)?)),
    )?;
    save_dev(dir, &state)?;
    Ok((state, installed))
}

/// Runs a handler in the folder's dev sandbox.
pub fn dev_run(client: &Client, dir: &Path, handler: &str, input: Value) -> Result<Value> {
    let state = load_dev(dir).ok_or("no dev sandbox yet; run `homestead dev` first")?;
    client
        .with_base(state.api_base.clone(), state.token.clone())
        .call(
            "POST",
            &format!("apps/{}:runHandler", state.app),
            Some(&json!({"handler": handler, "input": input})),
        )
}

/// The newest modification time under a folder, to notice saves.
pub fn newest_change(dir: &Path) -> SystemTime {
    fn walk(dir: &Path, newest: &mut SystemTime) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || SKIP.contains(&name.as_str()) {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                walk(&p, newest);
            } else if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                if t > *newest {
                    *newest = t;
                }
            }
        }
    }
    let mut newest = SystemTime::UNIX_EPOCH;
    walk(dir, &mut newest);
    newest
}

/// Previews a deploy: what the admin will approve.
pub fn deploy_preview(client: &Client, dir: &Path) -> Result<Value> {
    let files = read_bundle(dir)?;
    validate(&files)?;
    client.call("POST", "v1/apps:previewInstall", Some(&encode(&files)))
}

/// Installs directly as an admin, or proposes when the token can't install.
pub fn deploy(client: &Client, dir: &Path) -> Result<Value> {
    let files = read_bundle(dir)?;
    validate(&files)?;
    let bundle = encode(&files);
    match client.call("POST", "v1/apps:install", Some(&bundle)) {
        Ok(app) => Ok(json!({"installed": app})),
        Err(e) if e.starts_with("403") => {
            let manifest = Manifest::parse(&files["manifest.json"]).map_err(|e| e.to_string())?;
            let mut body = bundle;
            body["kind"] = "app_install".into();
            body["title"] =
                format!("Install {} {}", manifest.display_name, manifest.version).into();
            body["summary"] = manifest.description.clone().into();
            Ok(json!({"proposed": client.call("POST", "v1/proposals", Some(&body))?}))
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn react_template_scaffolds_valid_bundle() {
        let base = std::env::temp_dir().join(format!(
            "homestead-cli-react-{}",
            homestead_core::ids::random(10)
        ));
        std::fs::create_dir_all(&base).unwrap();
        let root = new_react_app(&base, "family-chores").unwrap();
        let files = read_bundle(&root).unwrap();
        let perms = validate(&files).unwrap();
        assert!(!perms.is_empty());
        assert!(files.contains_key("App.tsx"));
        assert!(files.contains_key("handlers/inbox.js"));
        let _ = std::fs::remove_dir_all(&base);
    }
}

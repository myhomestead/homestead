//! Outbound local AI harness runner and first-party MCP discovery.
//!
//! Homestead integrates with the three major AI ecosystems strictly within
//! their official, supported protocols:
//!
//! - **Claude (Anthropic):** strictly first-party Inbound MCP (`POST /mcp` +
//!   OAuth 2.1) via Claude Desktop, `claude.ai`, and Claude Code. Never spawned
//!   as an outbound CLI subprocess.
//! - **OpenAI Codex:** official `codex app-server` JSON-RPC over stdio (plus
//!   Inbound MCP for ChatGPT & Codex CLI).
//! - **Google Gemini CLI:** official `gemini --acp` ACP v1 JSON-RPC 2.0 over
//!   stdio (plus Inbound MCP for Gemini & Gemini CLI).
//!
//! Every local harness run is admin-only, blocked over the remote front door,
//! isolated in a fresh empty temporary scratch directory with a scrubbed
//! environment, and given a short-lived least-privilege Homestead MCP token
//! (`schema:read`, `sandboxes:write`, `proposals:write` — zero real household
//! data read access) that is revoked as soon as the run finishes or is
//! cancelled.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use homestead_core::oauth::BUILD_SCOPES;
use homestead_core::{ids, timefmt, Error, Principal};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

const SETTING_CODEX_BIN: &str = "harness_codex_bin";
const SETTING_GEMINI_BIN: &str = "harness_gemini_bin";

const MAX_CONCURRENT_RUNS: usize = 3;
const MAX_STORED_RUNS: usize = 25;
const MAX_EVENTS_PER_RUN: usize = 500;
const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_PROMPT_CHARS: usize = 16_000;
const EPHEMERAL_TOKEN_TTL_SECS: i64 = 3600;
const RUN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const IDLE_SESSION_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const CANCEL_GRACE: Duration = Duration::from_millis(1500);
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Safe host environment variables forwarded to local vendor CLIs so they can
/// read their own user-managed auth/config and reach their own vendor APIs,
/// without ever exposing Homestead secrets or database paths.
const BASE_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "TEMP",
    "TMP",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
];

const CODEX_ENV_ALLOWLIST: &[&str] = &["CODEX_HOME", "OPENAI_API_KEY", "OPENAI_BASE_URL"];

const GEMINI_ENV_ALLOWLIST: &[&str] = &[
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "GEMINI_CLI_HOME",
    "GOOGLE_GENAI_USE_VERTEXAI",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HarnessKind {
    HomesteadAi,
    Codex,
    Gemini,
}

impl HarnessKind {
    fn parse(raw: &str) -> Result<Self, ApiError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "homestead_ai" | "homestead-ai" | "builtin" => Ok(Self::HomesteadAi),
            "codex" | "openai-codex" => Ok(Self::Codex),
            "gemini" | "gemini-cli" => Ok(Self::Gemini),
            "claude" | "claude-code" | "anthropic" => Err(ApiError(Error::invalid(
                "Claude connects strictly through first-party MCP (Claude Desktop, claude.ai, or Claude Code) and is not spawned as a local CLI runner.",
            ))),
            other => Err(ApiError(Error::invalid(format!(
                "unknown harness \"{other}\"; supported harnesses are \"homestead_ai\", \"codex\", and \"gemini\""
            )))),
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::HomesteadAi => "homestead_ai",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            Self::HomesteadAi => "Homestead AI",
            Self::Codex => "OpenAI Codex",
            Self::Gemini => "Google Gemini CLI",
        }
    }

    fn is_local_cli(self) -> bool {
        matches!(self, Self::Codex | Self::Gemini)
    }

    fn setting_key(self) -> &'static str {
        match self {
            Self::HomesteadAi => "",
            Self::Codex => SETTING_CODEX_BIN,
            Self::Gemini => SETTING_GEMINI_BIN,
        }
    }

    fn default_bin_name(self) -> &'static str {
        match self {
            Self::HomesteadAi => "",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
        }
    }

    fn vendor_env_allowlist(self) -> &'static [&'static str] {
        match self {
            Self::HomesteadAi => &[],
            Self::Codex => CODEX_ENV_ALLOWLIST,
            Self::Gemini => GEMINI_ENV_ALLOWLIST,
        }
    }
}

fn homestead_ai_studio_status(hub: &Hub) -> (bool, Option<String>) {
    let admin = Principal::Person {
        id: "admin".into(),
        role: homestead_core::Role::Admin,
    };
    let Ok(caps) = crate::ai::AiService::capabilities_for_hub(hub, &admin) else {
        return (false, None);
    };
    if !caps.available || (!caps.tiers.smart && !caps.tiers.fast) {
        return (false, None);
    }
    let tier_label = if caps.tiers.smart {
        "Smart tier"
    } else {
        "Fast tier"
    };
    let provider_hint = hub
        .store
        .ai_settings()
        .ok()
        .and_then(|cfg| {
            let tier = if caps.tiers.smart {
                &cfg.tiers.smart
            } else {
                &cfg.tiers.fast
            };
            let model = tier.model.trim();
            (!model.is_empty()).then(|| format!("{model} · {tier_label}"))
        })
        .unwrap_or_else(|| tier_label.to_string());
    (true, Some(provider_hint))
}

#[derive(Debug, Clone, Serialize)]
pub struct RunEvent {
    pub seq: u64,
    pub time: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunMessage {
    pub role: String,
    pub text: String,
    pub time: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentRun {
    pub path: String,
    pub id: String,
    pub harness: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub interactive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_app_id: Option<String>,
    pub prompt: String,
    pub state: String,
    pub created_by: String,
    pub create_time: String,
    pub update_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub output: String,
    pub messages: Vec<RunMessage>,
    pub events: Vec<RunEvent>,
    pub proposals: Vec<String>,
    pub preview_urls: Vec<String>,
}

impl AgentRun {
    fn is_terminal(&self) -> bool {
        matches!(self.state.as_str(), "succeeded" | "failed" | "cancelled")
    }
}

enum SessionCmd {
    Reply(String),
    Close,
}

struct RunEntry {
    run: AgentRun,
    tx: broadcast::Sender<RunEvent>,
    cancel: CancellationToken,
    cmd_tx: Option<mpsc::Sender<SessionCmd>>,
    next_seq: u64,
}

#[derive(Default)]
pub struct AgentHarnesses {
    runs: Mutex<HashMap<String, Arc<Mutex<RunEntry>>>>,
    order: Mutex<Vec<String>>,
}

impl AgentHarnesses {
    fn insert(&self, entry: Arc<Mutex<RunEntry>>, id: String) -> Result<(), ApiError> {
        let mut runs = self.runs.lock().expect("harnesses runs lock");
        let active = runs
            .values()
            .filter(|e| !e.lock().expect("run lock").run.is_terminal())
            .count();
        if active >= MAX_CONCURRENT_RUNS {
            return Err(ApiError(Error::ResourceExhausted(format!(
                "already running {MAX_CONCURRENT_RUNS} local assistant runs; wait for one to finish or cancel it"
            ))));
        }
        runs.insert(id.clone(), entry);
        let mut order = self.order.lock().expect("harnesses order lock");
        order.push(id);
        // Prune oldest terminal runs beyond MAX_STORED_RUNS.
        while order.len() > MAX_STORED_RUNS {
            if let Some(pos) = order.iter().position(|rid| {
                runs.get(rid)
                    .map(|e| e.lock().expect("run lock").run.is_terminal())
                    .unwrap_or(true)
            }) {
                let evicted = order.remove(pos);
                runs.remove(&evicted);
            } else {
                break;
            }
        }
        Ok(())
    }

    fn get(&self, id: &str) -> Option<Arc<Mutex<RunEntry>>> {
        let id = id.trim().strip_prefix("agent-runs/").unwrap_or(id.trim());
        self.runs.lock().expect("harnesses runs lock").get(id).cloned()
    }

    fn list(&self) -> Vec<AgentRun> {
        let order = self.order.lock().expect("harnesses order lock").clone();
        let runs = self.runs.lock().expect("harnesses runs lock");
        let mut out = Vec::new();
        for id in order.into_iter().rev() {
            if let Some(entry) = runs.get(&id) {
                out.push(entry.lock().expect("run lock").run.clone());
            }
        }
        out
    }
}

/// Ensures ephemeral builder app/token revocation and temp scratch directory
/// cleanup always happen on exit, error, cancellation, or drop.
struct RunCleanupGuard {
    hub: Arc<Hub>,
    ephemeral_app_id: Option<String>,
    scratch_dir: Option<PathBuf>,
}

impl RunCleanupGuard {
    fn cleanup(&mut self) {
        if let Some(app_id) = self.ephemeral_app_id.take() {
            let _ = self.hub.store.delete_app(&app_id);
        }
        if let Some(dir) = self.scratch_dir.take() {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

impl Drop for RunCleanupGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn require_not_front_door(headers: &HeaderMap, action: &str) -> Result<(), ApiError> {
    if headers.get("x-homestead-via-front-door").is_some() {
        return Err(ApiError(Error::PermissionDenied(format!(
            "{action} is only available on your home network or this computer, not through the front door"
        ))));
    }
    Ok(())
}

fn find_in_path(bin_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin_name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            for ext in ["exe", "cmd", "bat"] {
                let win = dir.join(format!("{bin_name}.{ext}"));
                if win.is_file() {
                    return Some(win);
                }
            }
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn resolve_binary(hub: &Hub, kind: HarnessKind) -> (Option<PathBuf>, Option<String>) {
    let configured = hub
        .store
        .setting(kind.setting_key())
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref custom) = configured {
        let p = PathBuf::from(custom);
        if is_executable_file(&p) {
            return (Some(p), configured);
        }
        return (None, configured);
    }
    (find_in_path(kind.default_bin_name()), None)
}

async fn probe_version(bin: &Path) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(VERSION_PROBE_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    let raw = if !output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stdout).into_owned()
    } else {
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    raw.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|s| s.chars().take(120).collect())
}

fn cli_mcp_commands(mcp_url: &str, token: Option<&str>) -> Value {
    match token {
        Some(tok) => json!({
            "claude_code": format!(
                "claude mcp add --transport http --scope user homestead {mcp_url} --header \"Authorization: Bearer {tok}\""
            ),
            "codex_cli": format!(
                "codex mcp add homestead --url {mcp_url} --bearer-token-env-var HOMESTEAD_MCP_TOKEN"
            ),
            "gemini_cli": format!(
                "gemini mcp add --transport http --scope user homestead {mcp_url} -H \"Authorization: Bearer {tok}\""
            ),
        }),
        None => json!({
            "claude_code": format!("claude mcp add --transport http --scope user homestead {mcp_url}"),
            "codex_cli": format!("codex mcp add homestead --url {mcp_url}"),
            "gemini_cli": format!("gemini mcp add --transport http --scope user homestead {mcp_url}"),
        }),
    }
}

fn homestead_ai_hint(hub: &Hub) -> String {
    let Ok(cfg) = hub.store.ai_settings() else {
        return String::new();
    };
    if cfg.mode == "off" {
        return String::new();
    }
    if cfg.mode == "local" {
        " Homestead AI is enabled in local-only mode; if the app benefits from AI, declare `ai` in manifest.json with `default_local_only: true` and use `homestead.ai`.".to_string()
    } else {
        format!(
            " Homestead AI is enabled (mode: {}); if the app benefits from AI, declare `ai` in manifest.json and use `homestead.ai`.",
            cfg.mode
        )
    }
}

pub fn prompt_for_task(task: &homestead_core::AgentTask, extra: Option<&str>) -> String {
    let mut prompt = format!(
        "Work on Homestead agent task {} ({}): \"{}\".",
        task.id, task.kind, task.title
    );
    if !task.detail.trim().is_empty() {
        prompt.push_str("\n\nDetails:\n");
        prompt.push_str(task.detail.trim());
    }
    if task.context.is_object()
        && task
            .context
            .as_object()
            .is_some_and(|m| !m.is_empty())
    {
        if let Ok(ctx) = serde_json::to_string_pretty(&task.context) {
            prompt.push_str("\n\nStructured context:\n");
            prompt.push_str(&ctx);
        }
    }
    if let Some(extra) = extra.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str("\n\nAdditional instructions:\n");
        prompt.push_str(extra);
    }
    let kind_guidance = match task.kind.as_str() {
        "change_app" => " First call get_app_files for the target app to inspect its actual manifest and code, then create_sandbox (copy_apps: true) and iterate with sandbox_patch_files and sandbox_preview.",
        "remix_app" => " First load the source bundle with get_app_files (if installed) or get_registry_app_files (if from the registry). If forking as a new app, choose a fresh lowercase app id and set manifest.remixed_from; if keeping existing data, reuse or bind to the existing collection (via propose_binding if needed).",
        _ => "",
    };
    prompt.push_str(&format!(
        "\n\nUse ONLY the Homestead MCP server tools (do not modify local host files or run host shell commands). \
         First call list_agent_tasks and claim_agent_task for this task, read_docs, describe_homestead, and list_schemas.{kind_guidance} \
         Build and verify any app or binding in a sandbox (create_sandbox, sandbox_install or sandbox_patch_files, sandbox_call, sandbox_preview, validate_app), \
         submit your proposal (propose_app with sandbox_preview_url, or propose_binding), and call complete_agent_task with the proposal path. \
         Include the proposal path and sandbox preview link in your final summary."
    ));
    prompt
}

/// `GET /v1/homestead/agent-harnesses`
pub async fn get_harnesses(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
) -> ApiResult {
    who.require_admin()?;
    let via_front_door = headers.get("x-homestead-via-front-door").is_some();
    let mcp_url = format!("{}/mcp", crate::oauth::base_url(&hub, &headers));
    let cmds = cli_mcp_commands(&mcp_url, None);

    let (homestead_ai_ready, homestead_ai_ver) = homestead_ai_studio_status(&hub);
    let (codex_bin, codex_cfg) = resolve_binary(&hub, HarnessKind::Codex);
    let (gemini_bin, gemini_cfg) = resolve_binary(&hub, HarnessKind::Gemini);
    let (codex_ver, gemini_ver) = tokio::join!(
        async {
            match codex_bin.as_deref() {
                Some(p) => probe_version(p).await,
                None => None,
            }
        },
        async {
            match gemini_bin.as_deref() {
                Some(p) => probe_version(p).await,
                None => None,
            }
        }
    );

    ok_json(json!({
        "via_front_door": via_front_door,
        "mcp_url": mcp_url,
        "harnesses": [
            {
                "id": "homestead_ai",
                "display_name": "Homestead AI",
                "protocol": "builtin-studio",
                "mode": "builtin",
                "installed": homestead_ai_ready,
                "runnable": homestead_ai_ready,
                "version": homestead_ai_ver,
                "note": if homestead_ai_ready {
                    "Runs live in App Studio using the AI provider you already configured in Settings — no terminal tools needed."
                } else {
                    "Connect ChatGPT, a local model (Ollama / LM Studio), or an API key in Settings → AI & Assistants to unlock built-in App Studio."
                },
            },
            {
                "id": "codex",
                "display_name": "OpenAI Codex",
                "protocol": "codex-app-server",
                "mode": "local_harness_and_mcp",
                "installed": codex_bin.is_some(),
                "runnable": codex_bin.is_some() && !via_front_door,
                "binary_path": codex_bin.as_ref().map(|p| p.display().to_string()),
                "configured_path": codex_cfg,
                "version": codex_ver,
                "mcp_cli_command": cmds["codex_cli"],
                "install_hint": "Install OpenAI Codex CLI (`codex`) and sign in with your ChatGPT account or OpenAI key.",
            },
            {
                "id": "gemini",
                "display_name": "Google Gemini CLI",
                "protocol": "acp-v1",
                "mode": "local_harness_and_mcp",
                "installed": gemini_bin.is_some(),
                "runnable": gemini_bin.is_some() && !via_front_door,
                "binary_path": gemini_bin.as_ref().map(|p| p.display().to_string()),
                "configured_path": gemini_cfg,
                "version": gemini_ver,
                "mcp_cli_command": cmds["gemini_cli"],
                "install_hint": "Install Google Gemini CLI (`gemini`) and sign in with your Google account or Gemini API key.",
            },
            {
                "id": "claude",
                "display_name": "Claude (Anthropic)",
                "protocol": "mcp-first-party",
                "mode": "first_party_mcp_only",
                "installed": false,
                "runnable": false,
                "mcp_cli_command": cmds["claude_code"],
                "note": "Claude connects strictly through first-party MCP (Claude Desktop, claude.ai Custom Connector, or Claude Code).",
            }
        ]
    }))
}

/// `PATCH /v1/homestead/agent-harnesses`
pub async fn patch_harnesses(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    require_not_front_door(&headers, "changing local harness paths")?;
    let body = crate::parse_json(&body)?;
    for (field, setting) in [
        ("codex_bin", SETTING_CODEX_BIN),
        ("gemini_bin", SETTING_GEMINI_BIN),
    ] {
        if let Some(val) = body.get(field) {
            if val.is_null() {
                hub.store.put_setting(setting, "")?;
            } else if let Some(s) = val.as_str() {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    hub.store.put_setting(setting, "")?;
                } else {
                    if trimmed.contains('\0') {
                        return Err(ApiError(Error::invalid(format!(
                            "{field} must not contain NUL bytes"
                        ))));
                    }
                    let path = PathBuf::from(trimmed);
                    if !is_executable_file(&path) {
                        return Err(ApiError(Error::invalid(format!(
                            "{field} does not point to an executable file: {trimmed}"
                        ))));
                    }
                    hub.store.put_setting(setting, trimmed)?;
                }
            } else {
                return Err(ApiError(Error::invalid(format!(
                    "{field} must be a string or null"
                ))));
            }
        }
    }
    hub.store
        .log_auth(&who.path(), "agent_harnesses.update", "homestead/agent-harnesses")?;
    get_harnesses(State(hub), Auth(who), headers).await
}

/// `POST /v1/agent-tasks/{id}:mcpGrant`
/// Mints a short-lived least-privilege builder token (zero real record read
/// access) plus ready-to-paste first-party CLI commands for Claude Code,
/// Codex CLI, and Gemini CLI.
pub async fn issue_task_mcp_grant(
    hub: &Arc<Hub>,
    who: &Principal,
    headers: &HeaderMap,
    task_id: &str,
) -> ApiResult {
    who.require_admin()?;
    require_not_front_door(headers, "minting single-task MCP tokens")?;
    let task = hub.store.agent_task(task_id)?;
    let app_id = ids::generate("mg");
    let scopes: Vec<String> = BUILD_SCOPES.iter().map(|s| (*s).to_string()).collect();
    hub.store
        .create_app(Some(&app_id), &format!("MCP grant ({})", task.id), scopes)?;
    let issued = hub
        .store
        .issue_app_token_ttl(&app_id, EPHEMERAL_TOKEN_TTL_SECS)?;
    hub.store
        .log_auth(&who.path(), "agent_task.mcp_grant", &task.path)?;
    let mcp_url = format!("{}/mcp", crate::oauth::base_url(hub, headers));
    ok_json(json!({
        "task_id": task.id,
        "app_id": app_id,
        "token": issued.token,
        "expire_time": issued.expire_time,
        "scopes": BUILD_SCOPES,
        "mcp_url": mcp_url,
        "prompt": prompt_for_task(&task, None),
        "commands": cli_mcp_commands(&mcp_url, Some(&issued.token)),
        "oauth_commands": cli_mcp_commands(&mcp_url, None),
    }))
}

struct StartRunOpts<'a> {
    harness: &'a str,
    task_id: Option<&'a str>,
    extra_prompt: Option<&'a str>,
    interactive: bool,
    mode: Option<&'a str>,
    app_id: Option<&'a str>,
}

/// `POST /v1/agent-runs`
pub async fn start_run(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let body = crate::parse_json(&body)?;
    let task_id = body
        .get("task_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let harness = body
        .get("harness")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError(Error::invalid("harness is required (\"codex\" or \"gemini\")")))?;
    let extra_prompt = body
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let interactive = body
        .get("interactive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mode = body
        .get("mode")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let app_id = body
        .get("app_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    start_run_inner(
        hub,
        who,
        headers,
        StartRunOpts {
            harness,
            task_id,
            extra_prompt,
            interactive,
            mode,
            app_id,
        },
    )
    .await
}

/// `POST /v1/agent-tasks/{id}:run`
pub async fn start_task_run(
    hub: Arc<Hub>,
    who: Principal,
    headers: HeaderMap,
    task_id: &str,
    body: &[u8],
) -> ApiResult {
    let body = if body.is_empty() {
        json!({})
    } else {
        crate::parse_json(body)?
    };
    let harness = body
        .get("harness")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError(Error::invalid("harness is required (\"codex\" or \"gemini\")")))?;
    let extra_prompt = body
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let interactive = body
        .get("interactive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    start_run_inner(
        hub,
        who,
        headers,
        StartRunOpts {
            harness,
            task_id: Some(task_id),
            extra_prompt,
            interactive,
            mode: None,
            app_id: None,
        },
    )
    .await
}

async fn start_run_inner(
    hub: Arc<Hub>,
    who: Principal,
    headers: HeaderMap,
    opts: StartRunOpts<'_>,
) -> ApiResult {
    who.require_admin()?;

    let kind = HarnessKind::parse(opts.harness)?;
    if kind.is_local_cli() {
        require_not_front_door(&headers, "running local AI harnesses")?;
    }
    let bin = if kind.is_local_cli() {
        let (Some(b), _) = resolve_binary(&hub, kind) else {
            return Err(ApiError(Error::FailedPrecondition(format!(
                "{} (`{}`) was not found on this computer. Install it or configure its path in Assistants settings.",
                kind.display_name(),
                kind.default_bin_name()
            ))));
        };
        Some(b)
    } else {
        let (ready, _) = homestead_ai_studio_status(&hub);
        if !ready {
            return Err(ApiError(Error::FailedPrecondition(
                "No AI provider is configured yet. Connect ChatGPT, Ollama, or an API key in Settings → AI & Assistants.".into(),
            )));
        }
        None
    };

    let ai_hint = homestead_ai_hint(&hub);
    let interactive_note = if opts.interactive {
        " This is an interactive App Studio session: build and iterate in a single sandbox, share the sandbox_preview URL early so the admin can try it live while chatting with you, and only call propose_app when ready (passing sandbox_preview_url)."
    } else {
        ""
    };

    let (resolved_task_id, resolved_mode, resolved_app_id, display_user_msg, prompt) =
        if let Some(tid) = opts.task_id {
            let task = hub.store.agent_task(tid)?;
            let mut p = prompt_for_task(&task, opts.extra_prompt);
            p.push_str(&ai_hint);
            p.push_str(interactive_note);
            let ctx_app = task
                .context
                .get("app_id")
                .or_else(|| task.context.get("source_app"))
                .and_then(Value::as_str)
                .map(str::to_string);
            (
                Some(task.id.clone()),
                opts.mode.map(str::to_string).or_else(|| Some(task.kind.clone())),
                opts.app_id.map(str::to_string).or(ctx_app),
                task.title.clone(),
                p,
            )
        } else {
            let raw = opts
                .extra_prompt
                .ok_or_else(|| ApiError(Error::invalid("either task_id or prompt is required")))?;
            if raw.chars().count() > MAX_PROMPT_CHARS {
                return Err(ApiError(Error::invalid(format!(
                    "prompt must be at most {MAX_PROMPT_CHARS} characters"
                ))));
            }
            let mode_hint = match opts.mode {
                Some("change") | Some("change_app") => {
                    " First call get_app_files for the target app to inspect its manifest and code, then create_sandbox (copy_apps: true) and iterate with sandbox_patch_files and sandbox_preview."
                }
                Some("remix") | Some("remix_app") => {
                    " First load the source bundle with get_app_files (if installed) or get_registry_app_files (if from the registry). If forking as a new app, choose a fresh lowercase app id and set manifest.remixed_from; if keeping existing data, reuse or bind to the existing collection."
                }
                _ => "",
            };
            (
                None,
                opts.mode.map(str::to_string),
                opts.app_id.map(str::to_string),
                raw.to_string(),
                format!(
                    "{raw}\n\nUse ONLY the Homestead MCP server tools (do not modify local host files or run host shell commands).{mode_hint}{ai_hint}{interactive_note} \
                     Work in a Homestead sandbox, validate the bundle, and submit a proposal (passing sandbox_preview_url) for an admin to approve."
                ),
            )
        };

    let run_id = ids::generate("ar");
    let now = timefmt::now();

    // Mint an ephemeral, single-run, least-privilege MCP builder app & token
    // (zero real household data read access).
    let ephemeral_app_id = ids::generate("hr");
    let scopes: Vec<String> = BUILD_SCOPES.iter().map(|s| (*s).to_string()).collect();
    hub.store.create_app(
        Some(&ephemeral_app_id),
        &format!("{} (local run {run_id})", kind.display_name()),
        scopes,
    )?;
    let issued = match hub
        .store
        .issue_app_token_ttl(&ephemeral_app_id, EPHEMERAL_TOKEN_TTL_SECS)
    {
        Ok(tok) => tok,
        Err(e) => {
            let _ = hub.store.delete_app(&ephemeral_app_id);
            return Err(ApiError(e));
        }
    };

    // Create isolated empty scratch directory with strict permissions.
    let scratch_dir = std::env::temp_dir().join(format!("homestead-run-{run_id}"));
    if let Err(e) = create_scratch_dir(&scratch_dir) {
        let _ = hub.store.delete_app(&ephemeral_app_id);
        return Err(ApiError(Error::Internal(format!(
            "failed to create isolated run directory: {e}"
        ))));
    }

    let (tx, _) = broadcast::channel(256);
    let (cmd_tx, cmd_rx) = mpsc::channel::<SessionCmd>(16);
    let cancel = CancellationToken::new();
    let run = AgentRun {
        path: format!("agent-runs/{run_id}"),
        id: run_id.clone(),
        harness: kind.id().to_string(),
        task_id: resolved_task_id.clone(),
        interactive: opts.interactive,
        mode: resolved_mode,
        app_id: resolved_app_id,
        sandbox_id: None,
        preview_app_id: None,
        prompt: prompt.clone(),
        state: "starting".to_string(),
        created_by: who.path(),
        create_time: now.clone(),
        update_time: now.clone(),
        end_time: None,
        error: None,
        output: String::new(),
        messages: vec![RunMessage {
            role: "user".into(),
            text: display_user_msg,
            time: now,
        }],
        events: Vec::new(),
        proposals: Vec::new(),
        preview_urls: Vec::new(),
    };
    let entry = Arc::new(Mutex::new(RunEntry {
        run: run.clone(),
        tx,
        cancel: cancel.clone(),
        cmd_tx: opts.interactive.then_some(cmd_tx),
        next_seq: 1,
    }));

    if let Err(e) = hub.harnesses.insert(entry.clone(), run_id.clone()) {
        let _ = hub.store.delete_app(&ephemeral_app_id);
        let _ = std::fs::remove_dir_all(&scratch_dir);
        return Err(e);
    }

    hub.store
        .log_auth(&who.path(), "agent_run.start", &run.path)?;

    let mcp_url = hub.local_mcp_url();
    let ephemeral_app_id_for_run = ephemeral_app_id.clone();
    let guard = RunCleanupGuard {
        hub: hub.clone(),
        ephemeral_app_id: Some(ephemeral_app_id),
        scratch_dir: Some(scratch_dir.clone()),
    };

    let actor_path = who.path();
    let run_path = run.path.clone();
    let interactive = opts.interactive;
    tokio::spawn(async move {
        execute_run(
            hub,
            entry,
            kind,
            bin,
            scratch_dir,
            mcp_url,
            issued.token,
            ephemeral_app_id_for_run,
            who,
            prompt,
            resolved_task_id,
            interactive,
            cmd_rx,
            cancel,
            guard,
            actor_path,
            run_path,
        )
        .await;
    });

    ok_json(run)
}

/// `GET /v1/agent-runs`
pub async fn list_runs(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let runs = hub.harnesses.list();
    ok_json(json!({
        "agent_runs": runs,
        "results": runs,
    }))
}

/// `GET /v1/agent-runs/{id}`
pub async fn get_run(
    State(hub): State<AppState>,
    Auth(who): Auth,
    AxumPath(id): AxumPath<String>,
) -> ApiResult {
    who.require_admin()?;
    let entry = hub
        .harnesses
        .get(&id)
        .ok_or_else(|| ApiError(Error::NotFound(format!("agent-runs/{id} not found"))))?;
    let snapshot = entry.lock().expect("run lock").run.clone();
    ok_json(snapshot)
}

/// `POST /v1/agent-runs/{id}:cancel`, `:reply`, or `:close`
pub async fn run_method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
    AxumPath(id_method): AxumPath<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    match id_method.split_once(':') {
        Some((id, "cancel")) => {
            let entry = hub
                .harnesses
                .get(id)
                .ok_or_else(|| ApiError(Error::NotFound(format!("agent-runs/{id} not found"))))?;
            let is_builtin = entry.lock().expect("run lock").run.harness == "homestead_ai";
            if !is_builtin {
                require_not_front_door(&headers, "cancelling local AI harness runs")?;
            }
            let snapshot = {
                let guard = entry.lock().expect("run lock");
                guard.cancel.cancel();
                guard.run.clone()
            };
            hub.store
                .log_auth(&who.path(), "agent_run.cancel_requested", &snapshot.path)?;
            ok_json(snapshot)
        }
        Some((id, "reply")) => {
            let entry = hub
                .harnesses
                .get(id)
                .ok_or_else(|| ApiError(Error::NotFound(format!("agent-runs/{id} not found"))))?;
            let is_builtin = entry.lock().expect("run lock").run.harness == "homestead_ai";
            if !is_builtin {
                require_not_front_door(&headers, "replying to local AI harness sessions")?;
            }
            let body = crate::parse_json(&body)?;
            let prompt = body
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError(Error::invalid("prompt is required")))?;
            if prompt.chars().count() > MAX_PROMPT_CHARS {
                return Err(ApiError(Error::invalid(format!(
                    "prompt must be at most {MAX_PROMPT_CHARS} characters"
                ))));
            }
            let (tx, snapshot) = {
                let guard = entry.lock().expect("run lock");
                if !guard.run.interactive {
                    return Err(ApiError(Error::FailedPrecondition(
                        "this run is not an interactive session".into(),
                    )));
                }
                if guard.run.state != "waiting" {
                    return Err(ApiError(Error::FailedPrecondition(format!(
                        "session is currently {}; wait for the current turn to finish before replying",
                        guard.run.state
                    ))));
                }
                let tx = guard.cmd_tx.clone().ok_or_else(|| {
                    ApiError(Error::FailedPrecondition("session is already closed".into()))
                })?;
                (tx, guard.run.clone())
            };
            tx.send(SessionCmd::Reply(prompt.to_string()))
                .await
                .map_err(|_| ApiError(Error::FailedPrecondition("session is no longer active".into())))?;
            hub.store
                .log_auth(&who.path(), "agent_run.reply", &snapshot.path)?;
            ok_json(snapshot)
        }
        Some((id, "close")) => {
            let entry = hub
                .harnesses
                .get(id)
                .ok_or_else(|| ApiError(Error::NotFound(format!("agent-runs/{id} not found"))))?;
            let is_builtin = entry.lock().expect("run lock").run.harness == "homestead_ai";
            if !is_builtin {
                require_not_front_door(&headers, "closing local AI harness sessions")?;
            }
            let (tx, snapshot) = {
                let guard = entry.lock().expect("run lock");
                (guard.cmd_tx.clone(), guard.run.clone())
            };
            if let Some(tx) = tx {
                let _ = tx.send(SessionCmd::Close).await;
            }
            hub.store
                .log_auth(&who.path(), "agent_run.close", &snapshot.path)?;
            ok_json(snapshot)
        }
        _ => Err(ApiError(Error::NotFound(format!(
            "no method at agent-runs/{id_method}"
        )))),
    }
}

#[derive(Deserialize)]
pub struct StreamQuery {
    after_seq: Option<u64>,
}

/// `GET /v1/agent-runs/{id}/stream`
pub async fn stream_run(
    State(hub): State<AppState>,
    Auth(who): Auth,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<StreamQuery>,
) -> Result<axum::response::Response, ApiError> {
    who.require_admin()?;
    let entry = hub
        .harnesses
        .get(&id)
        .ok_or_else(|| ApiError(Error::NotFound(format!("agent-runs/{id} not found"))))?;
    let after_seq = q.after_seq.unwrap_or(0);

    let (backlog, mut rx, already_done, snapshot) = {
        let guard = entry.lock().expect("run lock");
        let backlog: Vec<RunEvent> = guard
            .run
            .events
            .iter()
            .filter(|e| e.seq > after_seq)
            .cloned()
            .collect();
        let rx = guard.tx.subscribe();
        let done = guard.run.is_terminal();
        (backlog, rx, done, guard.run.clone())
    };

    let (tx, mut out_rx) = mpsc::channel::<Result<Event, std::convert::Infallible>>(64);
    tokio::spawn(async move {
        let mut last_seq = after_seq;
        for ev in backlog {
            last_seq = last_seq.max(ev.seq);
            let data = serde_json::to_string(&ev).unwrap_or_default();
            if tx
                .send(Ok(Event::default().event(&ev.kind).data(data)))
                .await
                .is_err()
            {
                return;
            }
        }
        if already_done {
            let final_data = serde_json::to_string(&json!({
                "state": snapshot.state,
                "error": snapshot.error,
                "proposals": snapshot.proposals,
                "preview_urls": snapshot.preview_urls,
            }))
            .unwrap_or_default();
            let _ = tx
                .send(Ok(Event::default().event("snapshot").data(final_data)))
                .await;
            return;
        }
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if ev.seq <= last_seq {
                        continue;
                    }
                    last_seq = ev.seq;
                    let terminal = ev.kind == "done" || ev.kind == "error";
                    let data = serde_json::to_string(&ev).unwrap_or_default();
                    if tx
                        .send(Ok(Event::default().event(&ev.kind).data(data)))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    if terminal {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    });

    let stream = futures_util::stream::poll_fn(move |cx| out_rx.poll_recv(cx));
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response())
}

fn create_scratch_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn configure_scrubbed_env(cmd: &mut Command, kind: HarnessKind, mcp_url: &str, run_id: &str) {
    cmd.env_clear();
    for key in BASE_ENV_ALLOWLIST {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    for key in kind.vendor_env_allowlist() {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    cmd.env("HOMESTEAD_MCP_URL", mcp_url);
    cmd.env("HOMESTEAD_RUN_ID", run_id);
}

fn emit_event(
    entry: &Arc<Mutex<RunEntry>>,
    kind: &str,
    text: Option<String>,
    tool: Option<String>,
    status: Option<String>,
    detail: Option<Value>,
) {
    let mut guard = entry.lock().expect("run lock");
    let seq = guard.next_seq;
    guard.next_seq += 1;
    let now = timefmt::now();
    let run = &mut guard.run;
    run.update_time = now.clone();
    if kind == "delta" {
        if let Some(ref t) = text {
            if run.output.len() < MAX_OUTPUT_BYTES {
                let remaining = MAX_OUTPUT_BYTES - run.output.len();
                let chunk: String = t.chars().take(remaining).collect();
                run.output.push_str(&chunk);
            }
            extract_links_into(t, &mut run.proposals, &mut run.preview_urls);
        }
    } else if let Some(ref t) = text {
        extract_links_into(t, &mut run.proposals, &mut run.preview_urls);
    }
    if let Some(ref d) = detail {
        if let Ok(serialized) = serde_json::to_string(d) {
            extract_links_into(&serialized, &mut run.proposals, &mut run.preview_urls);
        }
    }
    if let Some(last_preview) = run.preview_urls.last() {
        if let Some((app, sb)) = parse_sandbox_preview_host(last_preview) {
            run.preview_app_id = Some(app);
            run.sandbox_id = Some(sb);
        }
    }
    let ev = RunEvent {
        seq,
        time: now,
        kind: kind.to_string(),
        text,
        tool,
        status,
        detail,
    };
    if guard.run.events.len() >= MAX_EVENTS_PER_RUN {
        guard.run.events.remove(0);
    }
    guard.run.events.push(ev.clone());
    let _ = guard.tx.send(ev);
}

fn parse_sandbox_preview_host(url: &str) -> Option<(String, String)> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))?;
    let host_port = rest.split('/').next()?;
    let host = host_port.split(':').next()?;
    let sub = host.split(".apps.").next()?;
    let (app, sb) = sub.rsplit_once("--")?;
    if !app.is_empty() && sb.starts_with("sb") && sb.len() >= 4 {
        Some((app.to_string(), sb.to_string()))
    } else {
        None
    }
}

fn record_message(entry: &Arc<Mutex<RunEntry>>, role: &str, text: String) {
    if text.trim().is_empty() {
        return;
    }
    let mut guard = entry.lock().expect("run lock");
    let now = timefmt::now();
    guard.run.messages.push(RunMessage {
        role: role.to_string(),
        text,
        time: now,
    });
}

fn emit_turn_done(entry: &Arc<Mutex<RunEntry>>, assistant_text: String) {
    record_message(entry, "assistant", assistant_text);
    set_state(entry, "waiting", None);
    let (proposals, previews, sandbox_id, preview_app_id) = {
        let g = entry.lock().expect("run lock");
        (
            g.run.proposals.clone(),
            g.run.preview_urls.clone(),
            g.run.sandbox_id.clone(),
            g.run.preview_app_id.clone(),
        )
    };
    emit_event(
        entry,
        "turn_done",
        Some("Waiting for your next message".into()),
        None,
        Some("waiting".into()),
        Some(json!({
            "state": "waiting",
            "proposals": proposals,
            "preview_urls": previews,
            "sandbox_id": sandbox_id,
            "preview_app_id": preview_app_id,
        })),
    );
}

fn set_state(entry: &Arc<Mutex<RunEntry>>, state: &str, error: Option<String>) {
    let mut guard = entry.lock().expect("run lock");
    let now = timefmt::now();
    guard.run.state = state.to_string();
    guard.run.update_time = now.clone();
    if error.is_some() {
        guard.run.error = error;
    }
    if guard.run.is_terminal() {
        guard.cmd_tx = None;
        if guard.run.end_time.is_none() {
            guard.run.end_time = Some(now);
        }
    }
}

fn extract_links_into(text: &str, proposals: &mut Vec<String>, preview_urls: &mut Vec<String>) {
    // Extract proposal paths (`proposals/pr...`).
    let mut rest = text;
    while let Some(idx) = rest.find("proposals/") {
        let after = &rest[idx..];
        let end = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '/' || c == '_' || c == '-'))
            .unwrap_or(after.len());
        let candidate = after[..end].trim_end_matches('/');
        if candidate.len() > "proposals/".len() && !proposals.iter().any(|p| p == candidate) {
            proposals.push(candidate.to_string());
        }
        rest = &after[end.max(1)..];
    }
    // Extract sandbox preview links (`http(s)://...#homestead_token=...`).
    for scheme in ["http://", "https://"] {
        let mut s = text;
        while let Some(idx) = s.find(scheme) {
            let after = &s[idx..];
            let end = after
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | '`')
                })
                .unwrap_or(after.len());
            let candidate = after[..end].trim_end_matches(['.', ',', ';']);
            if candidate.contains("#homestead_token=")
                && !preview_urls.iter().any(|u| u == candidate)
            {
                preview_urls.push(candidate.to_string());
            }
            s = &after[end.max(1)..];
        }
    }
}

fn is_homestead_mcp_tool(name_or_title: &str) -> bool {
    let lower = name_or_title.to_ascii_lowercase();
    if lower.contains("homestead") {
        return true;
    }
    crate::mcp::TOOL_NAMES
        .iter()
        .any(|tool| lower == *tool || lower.ends_with(&format!("_{tool}")) || lower.ends_with(&format!(":{tool}")) || lower.contains(&format!("/{tool}")))
}

#[allow(clippy::too_many_arguments)]
async fn execute_run(
    hub: Arc<Hub>,
    entry: Arc<Mutex<RunEntry>>,
    kind: HarnessKind,
    bin: Option<PathBuf>,
    scratch_dir: PathBuf,
    mcp_url: String,
    ephemeral_token: String,
    ephemeral_app_id: String,
    admin_principal: Principal,
    prompt: String,
    task_id: Option<String>,
    interactive: bool,
    cmd_rx: mpsc::Receiver<SessionCmd>,
    cancel: CancellationToken,
    mut guard: RunCleanupGuard,
    actor_path: String,
    run_path: String,
) {
    let run_id = entry.lock().expect("run lock").run.id.clone();
    set_state(&entry, "running", None);
    let start_msg = if kind == HarnessKind::HomesteadAi {
        "Starting Homestead AI Studio session".to_string()
    } else {
        format!("Starting {} in isolated scratch directory", kind.display_name())
    };
    emit_event(
        &entry,
        "status",
        Some(start_msg),
        None,
        Some("running".into()),
        None,
    );

    let fut = async {
        match kind {
            HarnessKind::HomesteadAi => {
                run_homestead_ai_session(
                    &hub,
                    &entry,
                    &ephemeral_app_id,
                    &admin_principal,
                    &prompt,
                    interactive,
                    cmd_rx,
                    &cancel,
                )
                .await
            }
            HarnessKind::Codex => {
                let bin = bin.ok_or_else(|| "codex binary missing".to_string())?;
                run_codex_app_server(
                    &entry,
                    &run_id,
                    &bin,
                    &scratch_dir,
                    &mcp_url,
                    &ephemeral_token,
                    &prompt,
                    interactive,
                    cmd_rx,
                    &cancel,
                )
                .await
            }
            HarnessKind::Gemini => {
                let bin = bin.ok_or_else(|| "gemini binary missing".to_string())?;
                run_gemini_acp(
                    &entry,
                    &run_id,
                    &bin,
                    &scratch_dir,
                    &mcp_url,
                    &ephemeral_token,
                    &prompt,
                    interactive,
                    cmd_rx,
                    &cancel,
                )
                .await
            }
        }
    };

    let overall_timeout = if interactive {
        Duration::from_secs(60 * 60)
    } else {
        RUN_TIMEOUT
    };
    let outcome = tokio::time::timeout(overall_timeout, fut).await;

    // Immediately revoke ephemeral MCP token & remove temp scratch dir BEFORE
    // publishing the final event so callers observing `done`/`error` see cleanup
    // already completed.
    guard.cleanup();

    // If linked to an agent task that now has a proposal path, surface it.
    if let Some(ref tid) = task_id {
        if let Ok(task) = hub.store.agent_task(tid) {
            if let Some(prop) = task.proposal {
                let mut g = entry.lock().expect("run lock");
                if !g.run.proposals.iter().any(|p| p == &prop) {
                    g.run.proposals.push(prop);
                }
            }
        }
    }

    match outcome {
        Ok(Ok(RunFinish::Succeeded)) => {
            set_state(&entry, "succeeded", None);
            let (proposals, previews, sandbox_id, preview_app_id) = {
                let g = entry.lock().expect("run lock");
                (
                    g.run.proposals.clone(),
                    g.run.preview_urls.clone(),
                    g.run.sandbox_id.clone(),
                    g.run.preview_app_id.clone(),
                )
            };
            emit_event(
                &entry,
                "done",
                Some("Run completed".into()),
                None,
                Some("succeeded".into()),
                Some(json!({
                    "state": "succeeded",
                    "proposals": proposals,
                    "preview_urls": previews,
                    "sandbox_id": sandbox_id,
                    "preview_app_id": preview_app_id,
                })),
            );
            let _ = hub.store.log_auth(&actor_path, "agent_run.finish", &run_path);
        }
        Ok(Ok(RunFinish::Cancelled)) => {
            set_state(&entry, "cancelled", None);
            emit_event(
                &entry,
                "done",
                Some("Run cancelled".into()),
                None,
                Some("cancelled".into()),
                Some(json!({"state": "cancelled"})),
            );
            let _ = hub.store.log_auth(&actor_path, "agent_run.cancel", &run_path);
        }
        Ok(Err(msg)) => {
            set_state(&entry, "failed", Some(msg.clone()));
            emit_event(
                &entry,
                "error",
                Some(msg.clone()),
                None,
                Some("failed".into()),
                Some(json!({"state": "failed", "error": msg})),
            );
            let _ = hub.store.log_auth(&actor_path, "agent_run.fail", &run_path);
        }
        Err(_) => {
            let msg = if interactive {
                "interactive session timed out after 60 minutes".to_string()
            } else {
                "local harness run timed out after 15 minutes".to_string()
            };
            set_state(&entry, "failed", Some(msg.clone()));
            emit_event(
                &entry,
                "error",
                Some(msg.clone()),
                None,
                Some("failed".into()),
                Some(json!({"state": "failed", "error": msg})),
            );
            let _ = hub.store.log_auth(&actor_path, "agent_run.timeout", &run_path);
        }
    }
}

enum RunFinish {
    Succeeded,
    Cancelled,
}

async fn send_json_line(stdin: &mut ChildStdin, val: &Value) -> Result<(), String> {
    let mut line = serde_json::to_string(val).map_err(|e| format!("encode rpc: {e}"))?;
    line.push('\n');
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("write rpc: {e}"))?;
    stdin.flush().await.map_err(|e| format!("flush rpc: {e}"))
}

async fn read_rpc_response(
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    expected_id: u64,
    entry: &Arc<Mutex<RunEntry>>,
) -> Result<Value, String> {
    let fut = async {
        while let Some(line) = lines
            .next_line()
            .await
            .map_err(|e| format!("read rpc: {e}"))?
        {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if msg.get("id").and_then(Value::as_u64) == Some(expected_id)
                && msg.get("method").is_none()
            {
                if let Some(err) = msg.get("error") {
                    let detail = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("JSON-RPC error");
                    return Err(detail.to_string());
                }
                return Ok(msg.get("result").cloned().unwrap_or(json!({})));
            }
            if let Some(method) = msg.get("method").and_then(Value::as_str) {
                emit_event(entry, "status", Some(format!("Event: {method}")), None, None, None);
            }
        }
        Err("harness closed stdout before responding".to_string())
    };
    tokio::time::timeout(HANDSHAKE_TIMEOUT, fut)
        .await
        .map_err(|_| "timed out waiting for harness handshake".to_string())?
}

fn spawn_stderr_drain(child: &mut Child, entry: Arc<Mutex<RunEntry>>) {
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            let mut count = 0usize;
            while let Ok(Some(line)) = lines.next_line().await {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                count += 1;
                if count <= 50 {
                    emit_event(
                        &entry,
                        "stderr",
                        Some(t.chars().take(500).collect()),
                        None,
                        None,
                        None,
                    );
                }
            }
        });
    }
}

async fn kill_child_cleanly(child: &mut Child) {
    let _ = child.kill().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

/// Escapes a string for a TOML double-quoted literal passed to `codex -c`.
fn toml_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Runs OpenAI's official `codex app-server` protocol (JSON-RPC NDJSON over stdio).
#[allow(clippy::too_many_arguments)]
async fn run_codex_app_server(
    entry: &Arc<Mutex<RunEntry>>,
    run_id: &str,
    bin: &Path,
    scratch_dir: &Path,
    mcp_url: &str,
    ephemeral_token: &str,
    prompt: &str,
    interactive: bool,
    mut cmd_rx: mpsc::Receiver<SessionCmd>,
    cancel: &CancellationToken,
) -> Result<RunFinish, String> {
    let mut cmd = Command::new(bin);
    cmd.arg("app-server")
        .arg("-c")
        .arg(format!("mcp_servers.homestead.url={}", toml_quote(mcp_url)))
        .arg("-c")
        .arg("mcp_servers.homestead.bearer_token_env_var=\"HOMESTEAD_MCP_TOKEN\"")
        .current_dir(scratch_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    configure_scrubbed_env(&mut cmd, HarnessKind::Codex, mcp_url, run_id);
    // Keep the bearer token strictly in process env (0o400), never in CLI args.
    cmd.env("HOMESTEAD_MCP_TOKEN", ephemeral_token);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch codex app-server: {e}"))?;
    spawn_stderr_drain(&mut child, entry.clone());

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "codex app-server stdin unavailable".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "codex app-server stdout unavailable".to_string())?;
    let mut lines = BufReader::new(stdout).lines();

    // 1. initialize
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": {
                    "name": "homestead",
                    "title": "Homestead",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "capabilities": {
                    "experimentalApi": false
                }
            }
        }),
    )
    .await?;
    let _init = read_rpc_response(&mut lines, 1, entry).await?;

    // 2. initialized notification
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "initialized",
            "params": {}
        }),
    )
    .await?;

    // 3. thread/start
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "thread/start",
            "params": {
                "cwd": scratch_dir.to_string_lossy(),
                "sandbox": "read-only",
                "approvalPolicy": "on-request"
            }
        }),
    )
    .await?;
    let thread_res = read_rpc_response(&mut lines, 2, entry).await?;
    let thread_id = thread_res
        .pointer("/thread/id")
        .or_else(|| thread_res.get("threadId"))
        .and_then(Value::as_str)
        .ok_or_else(|| "codex thread/start did not return a thread id".to_string())?
        .to_string();

    let mut next_rpc_id: u64 = 3;
    let mut current_prompt = prompt.to_string();

    loop {
        let turn_rpc_id = next_rpc_id;
        next_rpc_id += 1;

        // 4. turn/start
        send_json_line(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": turn_rpc_id,
                "method": "turn/start",
                "params": {
                    "threadId": thread_id,
                    "input": [{ "type": "text", "text": current_prompt }]
                }
            }),
        )
        .await?;
        let turn_res = read_rpc_response(&mut lines, turn_rpc_id, entry).await?;
        let turn_id = turn_res
            .pointer("/turn/id")
            .or_else(|| turn_res.get("turnId"))
            .and_then(Value::as_str)
            .map(str::to_string);

        let mut saw_delta = false;
        let mut turn_output = String::new();

        let turn_finished = loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    let mut params = json!({ "threadId": thread_id });
                    if let Some(ref tid) = turn_id {
                        params["turnId"] = json!(tid);
                    }
                    let interrupt_id = next_rpc_id;
                    let _ = send_json_line(&mut stdin, &json!({
                        "jsonrpc": "2.0",
                        "id": interrupt_id,
                        "method": "turn/interrupt",
                        "params": params
                    })).await;
                    let _ = tokio::time::timeout(CANCEL_GRACE, child.wait()).await;
                    kill_child_cleanly(&mut child).await;
                    return Ok(RunFinish::Cancelled);
                }
                next = lines.next_line() => {
                    let Some(line) = next.map_err(|e| format!("read codex stdout: {e}"))? else {
                        let status = child.wait().await.ok();
                        if status.is_some_and(|s| s.success()) && saw_delta {
                            record_message(entry, "assistant", turn_output);
                            return Ok(RunFinish::Succeeded);
                        }
                        return Err("codex app-server exited before completing the turn".to_string());
                    };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                        continue;
                    };

                    // Server-initiated JSON-RPC request (has both `id` and `method`).
                    if let (Some(req_id), Some(method)) = (msg.get("id").cloned(), msg.get("method").and_then(Value::as_str)) {
                        let params = msg.get("params").cloned().unwrap_or(json!({}));
                        if method.contains("requestApproval") {
                            let server_name = params
                                .get("server")
                                .or_else(|| params.get("serverName"))
                                .or_else(|| params.pointer("/toolCall/server"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let tool_name = params
                                .get("tool")
                                .or_else(|| params.get("toolName"))
                                .or_else(|| params.pointer("/toolCall/name"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let is_mcp_homestead = method.to_ascii_lowercase().contains("mcp")
                                && (server_name.eq_ignore_ascii_case("homestead")
                                    || is_homestead_mcp_tool(tool_name));
                            let decision = if is_mcp_homestead { "accept" } else { "decline" };
                            emit_event(
                                entry,
                                "permission",
                                Some(format!("{method}: {decision}")),
                                if tool_name.is_empty() { None } else { Some(tool_name.to_string()) },
                                Some(decision.into()),
                                None,
                            );
                            let _ = send_json_line(&mut stdin, &json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": { "decision": decision }
                            })).await;
                        } else {
                            let _ = send_json_line(&mut stdin, &json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "error": { "code": -32601, "message": format!("unsupported client method {method}") }
                            })).await;
                        }
                        continue;
                    }

                    // Server notifications.
                    if let Some(method) = msg.get("method").and_then(Value::as_str) {
                        let params = msg.get("params").cloned().unwrap_or(json!({}));
                        match method {
                            "item/agentMessage/delta" | "agentMessage/delta" => {
                                let delta = params
                                    .get("delta")
                                    .or_else(|| params.get("text"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                if !delta.is_empty() {
                                    saw_delta = true;
                                    turn_output.push_str(delta);
                                    emit_event(entry, "delta", Some(delta.to_string()), None, None, None);
                                }
                            }
                            "item/started" | "item/completed" => {
                                let item = params.get("item").unwrap_or(&params);
                                let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                                let status = if method == "item/started" { "in_progress" } else { "completed" };
                                if item_type == "agentMessage" && method == "item/completed" {
                                    if !saw_delta {
                                        if let Some(text) = item.get("text").and_then(Value::as_str) {
                                            if !text.is_empty() {
                                                saw_delta = true;
                                                turn_output.push_str(text);
                                                emit_event(entry, "delta", Some(text.to_string()), None, None, None);
                                            }
                                        }
                                    }
                                } else if item_type.contains("mcp") || item_type.contains("Tool") || item_type.contains("tool") {
                                    let tool_name = item
                                        .get("tool")
                                        .or_else(|| item.get("name"))
                                        .or_else(|| item.get("toolName"))
                                        .and_then(Value::as_str)
                                        .unwrap_or(item_type);
                                    emit_event(
                                        entry,
                                        "tool",
                                        None,
                                        Some(tool_name.to_string()),
                                        Some(status.to_string()),
                                        item.get("result").cloned(),
                                    );
                                }
                            }
                            "turn/completed" => {
                                let status = params
                                    .pointer("/turn/status")
                                    .or_else(|| params.get("status"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("completed");
                                match status {
                                    "interrupted" | "cancelled" => {
                                        kill_child_cleanly(&mut child).await;
                                        return Ok(RunFinish::Cancelled);
                                    }
                                    "failed" => {
                                        let err = params
                                            .pointer("/turn/error/message")
                                            .or_else(|| params.pointer("/error/message"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("codex turn failed");
                                        kill_child_cleanly(&mut child).await;
                                        return Err(err.to_string());
                                    }
                                    _ => break true,
                                }
                            }
                            "turn/failed" | "error" => {
                                let err = params
                                    .pointer("/error/message")
                                    .or_else(|| params.get("message"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("codex turn failed");
                                kill_child_cleanly(&mut child).await;
                                return Err(err.to_string());
                            }
                            _ => {}
                        }
                    }
                }
            }
        };

        if !turn_finished || !interactive {
            record_message(entry, "assistant", turn_output);
            kill_child_cleanly(&mut child).await;
            return Ok(RunFinish::Succeeded);
        }

        emit_turn_done(entry, turn_output);

        tokio::select! {
            _ = cancel.cancelled() => {
                kill_child_cleanly(&mut child).await;
                return Ok(RunFinish::Cancelled);
            }
            _ = tokio::time::sleep(IDLE_SESSION_TIMEOUT) => {
                kill_child_cleanly(&mut child).await;
                return Ok(RunFinish::Succeeded);
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(SessionCmd::Reply(next_prompt)) => {
                        record_message(entry, "user", next_prompt.clone());
                        emit_event(entry, "user_message", Some(next_prompt.clone()), None, None, None);
                        set_state(entry, "running", None);
                        emit_event(entry, "status", Some("Working on your follow-up…".into()), None, Some("running".into()), None);
                        current_prompt = next_prompt;
                    }
                    Some(SessionCmd::Close) | None => {
                        kill_child_cleanly(&mut child).await;
                        return Ok(RunFinish::Succeeded);
                    }
                }
            }
        }
    }
}

/// Runs Google's official `gemini --acp` protocol (ACP v1 JSON-RPC 2.0 over stdio).
#[allow(clippy::too_many_arguments)]
async fn run_gemini_acp(
    entry: &Arc<Mutex<RunEntry>>,
    run_id: &str,
    bin: &Path,
    scratch_dir: &Path,
    mcp_url: &str,
    ephemeral_token: &str,
    prompt: &str,
    interactive: bool,
    mut cmd_rx: mpsc::Receiver<SessionCmd>,
    cancel: &CancellationToken,
) -> Result<RunFinish, String> {
    let mut cmd = Command::new(bin);
    cmd.arg("--acp")
        .current_dir(scratch_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    configure_scrubbed_env(&mut cmd, HarnessKind::Gemini, mcp_url, run_id);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch gemini --acp: {e}"))?;
    spawn_stderr_drain(&mut child, entry.clone());

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "gemini --acp stdin unavailable".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "gemini --acp stdout unavailable".to_string())?;
    let mut lines = BufReader::new(stdout).lines();

    // 1. initialize (ACP v1) — advertise zero host fs/terminal capabilities.
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientInfo": {
                    "name": "homestead",
                    "title": "Homestead",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "clientCapabilities": {
                    "fs": {
                        "readTextFile": false,
                        "writeTextFile": false
                    },
                    "terminal": false
                }
            }
        }),
    )
    .await?;
    let _init = read_rpc_response(&mut lines, 1, entry).await?;

    // 2. session/new — pass Homestead's local HTTP MCP server directly over stdin.
    let abs_cwd = std::fs::canonicalize(scratch_dir).unwrap_or_else(|_| scratch_dir.to_path_buf());
    send_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": {
                "cwd": abs_cwd.to_string_lossy(),
                "mcpServers": [
                    {
                        "type": "http",
                        "name": "homestead",
                        "url": mcp_url,
                        "headers": [
                            {
                                "name": "Authorization",
                                "value": format!("Bearer {ephemeral_token}")
                            }
                        ]
                    }
                ]
            }
        }),
    )
    .await?;
    let sess_res = read_rpc_response(&mut lines, 2, entry).await?;
    let session_id = sess_res
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| "gemini session/new did not return a sessionId".to_string())?
        .to_string();

    let mut next_rpc_id: u64 = 3;
    let mut current_prompt = prompt.to_string();

    loop {
        let prompt_rpc_id = next_rpc_id;
        next_rpc_id += 1;

        // 3. session/prompt
        send_json_line(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": prompt_rpc_id,
                "method": "session/prompt",
                "params": {
                    "sessionId": session_id,
                    "prompt": [{ "type": "text", "text": current_prompt }]
                }
            }),
        )
        .await?;

        let mut turn_output = String::new();

        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = send_json_line(&mut stdin, &json!({
                        "jsonrpc": "2.0",
                        "method": "session/cancel",
                        "params": { "sessionId": session_id }
                    })).await;
                    let _ = tokio::time::timeout(CANCEL_GRACE, child.wait()).await;
                    kill_child_cleanly(&mut child).await;
                    return Ok(RunFinish::Cancelled);
                }
                next = lines.next_line() => {
                    let Some(line) = next.map_err(|e| format!("read gemini stdout: {e}"))? else {
                        return Err("gemini --acp exited before completing session/prompt".to_string());
                    };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                        continue;
                    };

                    // Distinguish server-initiated JSON-RPC requests (`method` + `id`)
                    // from the response to our `session/prompt` (`id == prompt_rpc_id`, no `method`).
                    if let Some(method) = msg.get("method").and_then(Value::as_str) {
                        let params = msg.get("params").cloned().unwrap_or(json!({}));
                        if let Some(req_id) = msg.get("id").cloned() {
                            if method == "session/request_permission" {
                                let tc = params.get("toolCall").cloned().unwrap_or(json!({}));
                                let title = tc.get("title").and_then(Value::as_str).unwrap_or("");
                                let tc_kind = tc.get("kind").and_then(Value::as_str).unwrap_or("");
                                let options = params
                                    .get("options")
                                    .and_then(Value::as_array)
                                    .cloned()
                                    .unwrap_or_default();

                                // Allow ONLY Homestead MCP tools; deny host shell/file mutations.
                                let forbidden_host_kind = matches!(
                                    tc_kind,
                                    "execute" | "edit" | "delete" | "move"
                                );
                                let allowed = !forbidden_host_kind && is_homestead_mcp_tool(title);

                                let outcome = if allowed {
                                    let opt_id = options
                                        .iter()
                                        .find(|o| o.get("kind").and_then(Value::as_str) == Some("allow_once"))
                                        .or_else(|| {
                                            options.iter().find(|o| {
                                                o.get("optionId")
                                                    .and_then(Value::as_str)
                                                    .is_some_and(|id| id.contains("proceed_once") || id.contains("allow"))
                                            })
                                        })
                                        .and_then(|o| o.get("optionId").and_then(Value::as_str));
                                    if let Some(id) = opt_id {
                                        json!({ "outcome": "selected", "optionId": id })
                                    } else {
                                        json!({ "outcome": "cancelled" })
                                    }
                                } else {
                                    let reject_id = options
                                        .iter()
                                        .find(|o| o.get("kind").and_then(Value::as_str) == Some("reject_once"))
                                        .and_then(|o| o.get("optionId").and_then(Value::as_str));
                                    if let Some(id) = reject_id {
                                        json!({ "outcome": "selected", "optionId": id })
                                    } else {
                                        json!({ "outcome": "cancelled" })
                                    }
                                };
                                emit_event(
                                    entry,
                                    "permission",
                                    Some(format!(
                                        "{}: {}",
                                        if title.is_empty() { "tool" } else { title },
                                        if allowed { "allowed" } else { "denied" }
                                    )),
                                    if title.is_empty() { None } else { Some(title.to_string()) },
                                    Some(if allowed { "allowed" } else { "denied" }.into()),
                                    None,
                                );
                                let _ = send_json_line(&mut stdin, &json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "result": { "outcome": outcome }
                                })).await;
                            } else {
                                let _ = send_json_line(&mut stdin, &json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "error": { "code": -32601, "message": format!("unsupported client method {method}") }
                                })).await;
                            }
                        } else if method == "session/update" {
                            let update = params.get("update").unwrap_or(&params);
                            let kind_name = update
                                .get("sessionUpdate")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            match kind_name {
                                "agent_message_chunk" => {
                                    let text = update
                                        .pointer("/content/text")
                                        .or_else(|| update.get("text"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    if !text.is_empty() {
                                        turn_output.push_str(text);
                                        emit_event(entry, "delta", Some(text.to_string()), None, None, None);
                                    }
                                }
                                "tool_call" | "tool_call_update" => {
                                    let title = update
                                        .get("title")
                                        .or_else(|| update.get("toolCallId"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("tool");
                                    let status = update
                                        .get("status")
                                        .and_then(Value::as_str)
                                        .unwrap_or("in_progress");
                                    emit_event(
                                        entry,
                                        "tool",
                                        None,
                                        Some(title.to_string()),
                                        Some(status.to_string()),
                                        update.get("content").cloned(),
                                    );
                                }
                                _ => {}
                            }
                        }
                        continue;
                    }

                    // Response to `session/prompt` (id == prompt_rpc_id).
                    if msg.get("id").and_then(Value::as_u64) == Some(prompt_rpc_id) {
                        if let Some(err) = msg.get("error") {
                            let detail = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("gemini session/prompt failed");
                            kill_child_cleanly(&mut child).await;
                            return Err(detail.to_string());
                        }
                        let stop = msg
                            .pointer("/result/stopReason")
                            .and_then(Value::as_str)
                            .unwrap_or("end_turn");
                        if stop == "cancelled" {
                            kill_child_cleanly(&mut child).await;
                            return Ok(RunFinish::Cancelled);
                        }
                        break;
                    }
                }
            }
        }

        if !interactive {
            record_message(entry, "assistant", turn_output);
            kill_child_cleanly(&mut child).await;
            return Ok(RunFinish::Succeeded);
        }

        emit_turn_done(entry, turn_output);

        tokio::select! {
            _ = cancel.cancelled() => {
                kill_child_cleanly(&mut child).await;
                return Ok(RunFinish::Cancelled);
            }
            _ = tokio::time::sleep(IDLE_SESSION_TIMEOUT) => {
                kill_child_cleanly(&mut child).await;
                return Ok(RunFinish::Succeeded);
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(SessionCmd::Reply(next_prompt)) => {
                        record_message(entry, "user", next_prompt.clone());
                        emit_event(entry, "user_message", Some(next_prompt.clone()), None, None, None);
                        set_state(entry, "running", None);
                        emit_event(entry, "status", Some("Working on your follow-up…".into()), None, Some("running".into()), None);
                        current_prompt = next_prompt;
                    }
                    Some(SessionCmd::Close) | None => {
                        kill_child_cleanly(&mut child).await;
                        return Ok(RunFinish::Succeeded);
                    }
                }
            }
        }
    }
}

/// Built-in App Studio agent loop backed by Homestead's own configured AI
/// provider (`crate::ai::AiService`) and in-process sandbox-scoped MCP tools.
#[allow(clippy::too_many_arguments)]
async fn run_homestead_ai_session(
    hub: &Arc<Hub>,
    entry: &Arc<Mutex<RunEntry>>,
    ephemeral_app_id: &str,
    admin_principal: &Principal,
    initial_prompt: &str,
    interactive: bool,
    mut cmd_rx: mpsc::Receiver<SessionCmd>,
    cancel: &CancellationToken,
) -> Result<RunFinish, String> {
    const MAX_STEPS_PER_TURN: usize = 16;
    const MAX_TRANSCRIPT_CHARS: usize = 64_000;

    let builder_principal = Principal::App {
        id: ephemeral_app_id.to_string(),
        scopes: BUILD_SCOPES.iter().map(|s| (*s).to_string()).collect(),
        extensions: Vec::new(),
        person: None,
        granted: Vec::new(),
    };

    let caps = crate::ai::AiService::capabilities_for_hub(hub, admin_principal)
        .map_err(|e| format!("Homestead AI unavailable: {e}"))?;
    let preferred_tier = if caps.tiers.smart {
        "smart".to_string()
    } else if caps.tiers.fast {
        "fast".to_string()
    } else {
        return Err("No Smart or Fast AI tier is configured in Settings → AI & Assistants.".into());
    };

    // Build compact tool catalog for the system prompt.
    let tool_catalog = crate::mcp::tools()
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    let name = t.get("name")?.as_str()?;
                    let desc = t.get("description").and_then(Value::as_str).unwrap_or("");
                    let props = t
                        .get("inputSchema")
                        .and_then(|s| s.get("properties"))
                        .and_then(Value::as_object)
                        .map(|m| m.keys().cloned().collect::<Vec<_>>().join(", "))
                        .unwrap_or_default();
                    Some(format!("- {name}({props}): {desc}"))
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();

    let system_prompt = format!(
        "{instructions}\n\n\
         You are running inside Homestead's built-in App Studio. You interact by returning ONE JSON object per step matching the required schema:\n\
         - To invoke a Homestead tool: {{\"action\":\"tool\",\"thought\":\"brief status\",\"tool_name\":\"<name>\",\"tool_args\":{{...}}}}\n\
         - To answer the user (after building/testing or when you need feedback): {{\"action\":\"reply\",\"message\":\"clear friendly response\"}}\n\n\
         Available tools:\n{tool_catalog}\n\n\
         Rules:\n\
         - Always work inside a sandbox (`create_sandbox`, `sandbox_install` or `sandbox_patch_files`, `sandbox_preview`) so the admin sees a live preview.\n\
         - Call `sandbox_preview` after installing or updating an app in the sandbox so the live preview iframe refreshes.\n\
         - Keep `message` friendly and concise for a non-technical household admin.",
        instructions = crate::mcp::INSTRUCTIONS_TEXT
    );

    let step_schema = json!({
        "type": "object",
        "required": ["action"],
        "properties": {
            "action": { "type": "string", "enum": ["tool", "reply"] },
            "thought": { "type": "string" },
            "tool_name": { "type": "string" },
            "tool_args": { "type": "object" },
            "message": { "type": "string" }
        }
    });

    let mut transcript = String::new();
    let mut current_prompt = initial_prompt.to_string();

    loop {
        if cancel.is_cancelled() {
            return Ok(RunFinish::Cancelled);
        }
        transcript.push_str(&format!("\nUSER:\n{current_prompt}\n"));

        let mut final_reply = String::new();
        for _step in 0..MAX_STEPS_PER_TURN {
            if cancel.is_cancelled() {
                return Ok(RunFinish::Cancelled);
            }
            // Keep transcript bounded from the front if it grows large.
            if transcript.chars().count() > MAX_TRANSCRIPT_CHARS {
                let keep_from = transcript
                    .char_indices()
                    .rev()
                    .nth(MAX_TRANSCRIPT_CHARS - 2_000)
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                transcript = format!(
                    "[earlier steps omitted]\n{}",
                    &transcript[keep_from..]
                );
            }

            let hub_clone = hub.clone();
            let admin_clone = admin_principal.clone();
            let sys_clone = system_prompt.clone();
            let prompt_clone = format!(
                "{transcript}\nRespond with your next JSON step (either action=\"tool\" or action=\"reply\")."
            );
            let tier_clone = preferred_tier.clone();
            let schema_clone = step_schema.clone();

            let ai_future = tokio::task::spawn_blocking(move || {
                let ctx = crate::ai::AiContext {
                    principal: &admin_clone,
                    actor_override: Some("app-studio"),
                    enforce_app_policy: false,
                    sandbox_stub: false,
                    timeout: Some(Duration::from_secs(120)),
                };
                let req = crate::ai::AiRequest {
                    prompt: prompt_clone,
                    system: Some(sys_clone),
                    tier: Some(tier_clone),
                    schema: Some(schema_clone),
                    blobs: Vec::new(),
                    max_tokens: Some(4096),
                    stream: false,
                };
                crate::ai::AiService::generate_for_hub(&hub_clone, &ctx, &req)
            });

            let ai_res = tokio::select! {
                _ = cancel.cancelled() => return Ok(RunFinish::Cancelled),
                res = ai_future => match res {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => return Err(format!("Homestead AI error: {e}")),
                    Err(e) => return Err(format!("Homestead AI task failed: {e}")),
                }
            };

            let step_val: Value = if let Some(d) = ai_res.data {
                d
            } else if let Some(ref txt) = ai_res.text {
                let cleaned = crate::ai::strip_code_fences(txt);
                serde_json::from_str(cleaned).unwrap_or_else(|_| {
                    json!({ "action": "reply", "message": txt })
                })
            } else {
                json!({ "action": "reply", "message": "Done." })
            };

            let action = step_val
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("reply");

            if action == "tool" {
                let tool_name = step_val
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("");
                if tool_name.is_empty() {
                    let msg = step_val
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Ready for your feedback.")
                        .to_string();
                    final_reply = msg;
                    break;
                }
                let tool_args = step_val
                    .get("tool_args")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));

                emit_event(
                    entry,
                    "tool",
                    step_val.get("thought").and_then(Value::as_str).map(str::to_string),
                    Some(tool_name.to_string()),
                    Some("started".into()),
                    None,
                );

                let tool_result =
                    crate::mcp::call_tool(hub, &builder_principal, tool_name, &tool_args).await;

                match tool_result {
                    Ok(val) => {
                        let serialized = serde_json::to_string(&val).unwrap_or_default();
                        emit_event(
                            entry,
                            "tool",
                            None,
                            Some(tool_name.to_string()),
                            Some("completed".into()),
                            Some(val.clone()),
                        );
                        // Also extract sandbox_id directly when create_sandbox succeeds.
                        if tool_name == "create_sandbox" {
                            if let Some(sb_id) = val.get("id").and_then(Value::as_str) {
                                let mut g = entry.lock().expect("run lock");
                                g.run.sandbox_id = Some(sb_id.to_string());
                            }
                        }
                        let snippet: String = serialized.chars().take(12_000).collect();
                        transcript.push_str(&format!(
                            "\nASSISTANT TOOL CALL {tool_name}({}):\nRESULT:\n{snippet}\n",
                            serde_json::to_string(&tool_args).unwrap_or_default()
                        ));
                    }
                    Err(err) => {
                        let err_msg = err.to_string();
                        emit_event(
                            entry,
                            "tool",
                            Some(err_msg.clone()),
                            Some(tool_name.to_string()),
                            Some("failed".into()),
                            None,
                        );
                        transcript.push_str(&format!(
                            "\nASSISTANT TOOL CALL {tool_name}:\nERROR: {err_msg}\n"
                        ));
                    }
                }
            } else {
                final_reply = step_val
                    .get("message")
                    .and_then(Value::as_str)
                    .or_else(|| step_val.get("thought").and_then(Value::as_str))
                    .unwrap_or("Done! Check the live preview and let me know what you'd like to adjust.")
                    .to_string();
                break;
            }
        }

        if final_reply.is_empty() {
            final_reply = "I finished this round of updates. Check the preview and let me know what you'd like to tweak next, or click Ship it when it's ready.".into();
        }
        transcript.push_str(&format!("\nASSISTANT:\n{final_reply}\n"));
        emit_event(entry, "delta", Some(final_reply.clone()), None, None, None);

        if !interactive {
            record_message(entry, "assistant", final_reply);
            return Ok(RunFinish::Succeeded);
        }

        emit_turn_done(entry, final_reply);

        tokio::select! {
            _ = cancel.cancelled() => return Ok(RunFinish::Cancelled),
            _ = tokio::time::sleep(IDLE_SESSION_TIMEOUT) => return Ok(RunFinish::Succeeded),
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(SessionCmd::Reply(next_prompt)) => {
                        record_message(entry, "user", next_prompt.clone());
                        emit_event(entry, "user_message", Some(next_prompt.clone()), None, None, None);
                        set_state(entry, "running", None);
                        emit_event(entry, "status", Some("Working on your follow-up…".into()), None, Some("running".into()), None);
                        current_prompt = next_prompt;
                    }
                    Some(SessionCmd::Close) | None => {
                        return Ok(RunFinish::Succeeded);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_is_strictly_first_party_never_spawned() {
        for name in ["claude", "Claude", "claude-code", "anthropic"] {
            let err = HarnessKind::parse(name).unwrap_err();
            assert!(err.0.to_string().contains("first-party MCP"));
        }
        assert_eq!(
            HarnessKind::parse("homestead_ai").ok(),
            Some(HarnessKind::HomesteadAi)
        );
        assert_eq!(HarnessKind::parse("codex").ok(), Some(HarnessKind::Codex));
        assert_eq!(HarnessKind::parse("gemini").ok(), Some(HarnessKind::Gemini));
    }

    #[test]
    fn extract_links_finds_proposals_and_sandbox_previews() {
        let mut proposals = Vec::new();
        let mut previews = Vec::new();
        extract_links_into(
            "Submitted proposals/pr12345abc and preview at http://recipes--sb99.apps.localhost:8787/#homestead_token=tok123.",
            &mut proposals,
            &mut previews,
        );
        assert_eq!(proposals, vec!["proposals/pr12345abc"]);
        assert_eq!(
            previews,
            vec!["http://recipes--sb99.apps.localhost:8787/#homestead_token=tok123"]
        );
    }

    #[test]
    fn homestead_mcp_tool_allowlist_blocks_host_tools() {
        assert!(is_homestead_mcp_tool("homestead:create_sandbox"));
        assert!(is_homestead_mcp_tool("mcp__homestead__propose_app"));
        assert!(is_homestead_mcp_tool("read_docs"));
        assert!(!is_homestead_mcp_tool("run_shell_command"));
        assert!(!is_homestead_mcp_tool("write_file"));
    }
}

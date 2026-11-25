//! End-to-end integration tests for:
//! - First-party MCP Streamable HTTP compliance (`GET`/`DELETE`/`POST /mcp`)
//! - Strict first-party-only policy for Claude (never spawned as a local CLI)
//! - Remote front-door blocking (`403`) for local harness spawning & MCP grants
//! - Outbound `codex app-server` JSON-RPC over stdio hitting live loopback `/mcp`
//! - Outbound `gemini --acp` ACP v1 JSON-RPC over stdio hitting live loopback `/mcp`
//! - Host permission denial vs Homestead MCP tool allowance
//! - Guaranteed ephemeral MCP token revocation (`401`) and temp scratch cleanup
//!   on completion AND cancellation.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use homestead_core::Store;
use homestead_hub::frontdoor::FrontDoorClient;
use homestead_hub::{router_shared, Config, Hub};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct TestServer {
    hub: Arc<Hub>,
    router: axum::Router,
    admin_token: String,
    _server_task: tokio::task::JoinHandle<()>,
}

async fn start_live_server() -> TestServer {
    let store = Store::open_in_memory().unwrap();
    let setup_token = store
        .complete_setup("Test Homestead", "ellis", "Ellis")
        .unwrap();
    let admin = store
        .start_session("people/ellis", Some("test"))
        .unwrap()
        .token;
    store.revoke_token(&setup_token.token).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://localhost:{}", addr.port());
    let local_origin = format!("http://127.0.0.1:{}", addr.port());

    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin,
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    hub.set_local_origin(&local_origin);
    let router = router_shared(hub.clone());
    let serve_router = router.clone();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            serve_router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    TestServer {
        hub,
        router,
        admin_token: admin,
        _server_task: handle,
    }
}

async fn call_json(
    router: &axum::Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
    via_front_door: bool,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let body = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let mut req = builder.body(body).unwrap();
    if via_front_door {
        req.extensions_mut()
            .insert(FrontDoorClient("203.0.113.42".into()));
    }
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, headers, json)
}

fn write_executable_script(dir: &Path, name: &str, content: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).unwrap();
    path
}

async fn wait_for_terminal_run(srv: &TestServer, run_id: &str) -> Value {
    for _ in 0..100 {
        let (st, _, run) = call_json(
            &srv.router,
            Method::GET,
            &format!("/v1/agent-runs/{run_id}"),
            Some(&srv.admin_token),
            None,
            false,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if matches!(
            run["state"].as_str(),
            Some("succeeded" | "failed" | "cancelled")
        ) {
            return run;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for run {run_id} to reach terminal state");
}

#[tokio::test]
async fn mcp_streamable_http_compliance_for_first_party_clients() {
    let srv = start_live_server().await;

    // Unauthenticated GET /mcp returns RFC 9728 OAuth challenge.
    let (st, headers, _) =
        call_json(&srv.router, Method::GET, "/mcp", None, None, false).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let www = headers
        .get(header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        www.contains("resource_metadata=") && www.contains("/.well-known/oauth-protected-resource/mcp"),
        "expected RFC 9728 WWW-Authenticate challenge, got: {www}"
    );

    // Authenticated GET /mcp returns 405 with Allow: POST per MCP Streamable HTTP §2.1.
    let (st, headers, _) = call_json(
        &srv.router,
        Method::GET,
        "/mcp",
        Some(&srv.admin_token),
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        headers.get(header::ALLOW).and_then(|v| v.to_str().ok()),
        Some("POST")
    );

    // DELETE /mcp returns 405 with Allow: POST.
    let (st, headers, _) = call_json(
        &srv.router,
        Method::DELETE,
        "/mcp",
        Some(&srv.admin_token),
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        headers.get(header::ALLOW).and_then(|v| v.to_str().ok()),
        Some("POST")
    );

    // POST /mcp initialize negotiates version and sets MCP-Protocol-Version + Cache-Control.
    let (st, headers, body) = call_json(
        &srv.router,
        Method::POST,
        "/mcp",
        Some(&srv.admin_token),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "clientInfo": { "name": "claude-code", "version": "1.0" }
            }
        })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        headers
            .get("mcp-protocol-version")
            .and_then(|v| v.to_str().ok()),
        Some("2025-06-18")
    );
    assert_eq!(
        headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
}

#[tokio::test]
async fn claude_strictly_first_party_and_front_door_blocking() {
    let srv = start_live_server().await;

    // Discovery explicitly lists Claude as first-party MCP only (never runnable locally).
    let (st, _, info) = call_json(
        &srv.router,
        Method::GET,
        "/v1/homestead/agent-harnesses",
        Some(&srv.admin_token),
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let harnesses = info["harnesses"].as_array().unwrap();
    let claude = harnesses.iter().find(|h| h["id"] == "claude").unwrap();
    assert_eq!(claude["mode"], "first_party_mcp_only");
    assert_eq!(claude["runnable"], false);
    assert!(claude["mcp_cli_command"]
        .as_str()
        .unwrap()
        .contains("claude mcp add --transport http --scope user homestead"));

    // Spawning Claude as an outbound CLI is always rejected.
    let (st, _, err) = call_json(
        &srv.router,
        Method::POST,
        "/v1/agent-runs",
        Some(&srv.admin_token),
        Some(json!({ "harness": "claude", "prompt": "Build an app" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(err["detail"]
        .as_str()
        .unwrap_or("")
        .contains("first-party MCP"));

    // Create a task so we can test :run and :mcpGrant.
    let (st, _, task) = call_json(
        &srv.router,
        Method::POST,
        "/v1/agent-tasks",
        Some(&srv.admin_token),
        Some(json!({
            "kind": "build_app",
            "title": "Family recipe book",
            "detail": "Store recipes and ingredients"
        })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let task_id = task["id"].as_str().unwrap();

    // Remote front door blocks local harness spawning, path editing, and :mcpGrant.
    for (method, path, body) in [
        (
            Method::POST,
            "/v1/agent-runs".to_string(),
            json!({ "harness": "codex", "prompt": "hi" }),
        ),
        (
            Method::POST,
            format!("/v1/agent-tasks/{task_id}:run"),
            json!({ "harness": "gemini" }),
        ),
        (
            Method::POST,
            format!("/v1/agent-tasks/{task_id}:mcpGrant"),
            json!({}),
        ),
        (
            Method::PATCH,
            "/v1/homestead/agent-harnesses".to_string(),
            json!({ "codex_bin": "" }),
        ),
    ] {
        let (st, _, _) = call_json(
            &srv.router,
            method,
            &path,
            Some(&srv.admin_token),
            Some(body),
            true,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "expected 403 over front door for {path}"
        );
    }

    // Local :mcpGrant mints a least-privilege token that can list_agent_tasks
    // but CANNOT read real household people records.
    let (st, _, grant) = call_json(
        &srv.router,
        Method::POST,
        &format!("/v1/agent-tasks/{task_id}:mcpGrant"),
        Some(&srv.admin_token),
        Some(json!({})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tok = grant["token"].as_str().unwrap();
    assert!(grant["commands"]["claude_code"]
        .as_str()
        .unwrap()
        .contains("claude mcp add"));
    assert!(grant["commands"]["codex_cli"]
        .as_str()
        .unwrap()
        .contains("codex mcp add"));
    assert!(grant["commands"]["gemini_cli"]
        .as_str()
        .unwrap()
        .contains("gemini mcp add"));

    // Can call list_agent_tasks via MCP.
    let (st, _, mcp_tasks) = call_json(
        &srv.router,
        Method::POST,
        "/mcp",
        Some(tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "list_agent_tasks", "arguments": { "state": "open" } }
        })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mcp_tasks["result"]["isError"], false);
    assert!(mcp_tasks["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains(task_id));

    // Cannot read real household people records (zero household data read access).
    let (st, _, mcp_people) = call_json(
        &srv.router,
        Method::POST,
        "/mcp",
        Some(tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "list_records", "arguments": { "collection": "people" } }
        })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mcp_people["result"]["isError"], true);
}

#[tokio::test]
async fn codex_app_server_end_to_end_with_live_mcp_and_cleanup() {
    let srv = start_live_server().await;
    let tmp = std::env::temp_dir().join(format!(
        "homestead-test-codex-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let probe_file = tmp.join("probe.json");

    let script = format!(
        r#"#!/usr/bin/env node
const fs = require("fs");
const readline = require("readline");

if (process.argv.includes("--version")) {{
  console.log("codex-cli 0.99.0-test");
  process.exit(0);
}}

const probePath = {probe_path};
const token = process.env.HOMESTEAD_MCP_TOKEN || "";
const mcpUrl = process.env.HOMESTEAD_MCP_URL || "";

// Ensure bearer token was NEVER leaked into argv and canary env var was scrubbed.
const tokenInArgv = process.argv.some((a) => token && a.includes(token));
const leakedCanary = Boolean(process.env.HOMESTEAD_TEST_SECRET_CANARY);

const rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});
const send = (obj) => process.stdout.write(JSON.stringify(obj) + "\n");

async function mcpCall(method, params) {{
  const res = await fetch(mcpUrl, {{
    method: "POST",
    headers: {{
      "content-type": "application/json",
      "authorization": "Bearer " + token,
    }},
    body: JSON.stringify({{ jsonrpc: "2.0", id: Math.floor(Math.random() * 100000), method, params }}),
  }});
  return res.json();
}}

const pending = new Map();
function askClient(id, method, params) {{
  return new Promise((resolve) => {{
    pending.set(id, resolve);
    send({{ jsonrpc: "2.0", id, method, params }});
  }});
}}

let initialized = false;
let threadCwd = "";
let developerInstructions = "";

rl.on("line", async (line) => {{
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.id && !msg.method && pending.has(msg.id)) {{
    const fn = pending.get(msg.id);
    pending.delete(msg.id);
    fn(msg.result || msg.error);
    return;
  }}
  if (msg.method === "initialize") {{
    send({{ jsonrpc: "2.0", id: msg.id, result: {{ userAgent: "codex-test/0.99" }} }});
  }} else if (msg.method === "initialized") {{
    initialized = true;
  }} else if (msg.method === "thread/start") {{
    threadCwd = msg.params.cwd || "";
    developerInstructions = msg.params.developerInstructions || "";
    send({{ jsonrpc: "2.0", id: msg.id, result: {{ thread: {{ id: "thr_test_1" }} }} }});
  }} else if (msg.method === "turn/start") {{
    send({{ jsonrpc: "2.0", id: msg.id, result: {{ turn: {{ id: "turn_test_1", status: "inProgress" }} }} }});
    // 1. Verify host shell/permissions approvals are DECLINED while Homestead MCP
    //    approvals (elicitation v2, requestUserInput, and legacy requestApproval) are ACCEPTED,
    //    and foreign MCP servers are DECLINED.
    const shellDecision = await askClient(501, "item/commandExecution/requestApproval", {{
      command: "rm -rf /",
    }});
    const mcpDecision = await askClient(502, "mcp/requestApproval", {{
      server: "homestead",
      tool: "propose_app",
    }});
    const elicitationAllow = await askClient(503, "mcpServer/elicitation/request", {{
      threadId: "thr_test_1",
      turnId: "turn_test_1",
      serverName: "homestead",
      mode: "form",
      message: "Allow homestead to run create_sandbox?",
      requestedSchema: {{ type: "object", properties: {{}} }},
      _meta: {{
        codex_approval_kind: "mcp_tool_call",
        codex_mcp_tool_name: "create_sandbox",
      }},
    }});
    const elicitationForeign = await askClient(504, "mcpServer/elicitation/request", {{
      threadId: "thr_test_1",
      turnId: "turn_test_1",
      serverName: "other-server",
      mode: "form",
      message: "Allow other-server to run delete_all?",
      requestedSchema: {{ type: "object", properties: {{}} }},
      _meta: {{
        codex_approval_kind: "mcp_tool_call",
        codex_mcp_tool_name: "delete_all",
      }},
    }});
    const userInputAllow = await askClient(505, "item/tool/requestUserInput", {{
      questions: [{{
        id: "mcp_tool_call_approval_call_1",
        header: "Approve MCP tool call?",
        question: "The homestead MCP server wants to run create_sandbox.",
        options: [
          {{ label: "Approve Once", description: "Allow once" }},
          {{ label: "Approve this session", description: "Allow for session" }},
          {{ label: "Cancel", description: "Decline" }},
        ],
      }}],
    }});
    const hostPerms = await askClient(506, "item/permissions/requestApproval", {{
      permissions: {{ fileSystem: {{ write: ["/tmp"] }} }},
    }});

    // 2. Call live Homestead MCP server with ephemeral token.
    const peopleCheck = await mcpCall("tools/call", {{ name: "list_records", arguments: {{ collection: "people" }} }});
    const tasksRes = await mcpCall("tools/call", {{ name: "list_agent_tasks", arguments: {{ state: "open" }} }});
    const tasksObj = JSON.parse(tasksRes.result.content[0].text);
    const taskId = tasksObj.agent_tasks[0].id;
    await mcpCall("tools/call", {{ name: "claim_agent_task", arguments: {{ id: taskId }} }});

    const bundleFiles = {{
      "manifest.json": JSON.stringify({{
        manifest_version: 1,
        id: "recipe-box",
        display_name: "Recipe Box",
        version: "0.1.0",
        description: "Family recipes",
        schema_version: 1,
        collections: [{{
          name: "recipes",
          type_name: "recipe",
          id_prefix: "rc",
          description: "Family recipes",
          fields: [{{ name: "title", kind: "string", required: true }}]
        }}],
        permissions: ["recipes:write"],
        extensions: [],
        pages: {{ entry: "index.html" }}
      }}),
      "index.html": "<!doctype html><h1>Recipes</h1>"
    }};
    const sbRes = await mcpCall("tools/call", {{
      name: "create_sandbox",
      arguments: {{ copy_apps: false, sample_data: true }}
    }});
    const sbObj = JSON.parse(sbRes.result.content[0].text);
    const sbId = sbObj.id;
    const installRes = await mcpCall("tools/call", {{
      name: "sandbox_install",
      arguments: {{ sandbox: sbId, files: bundleFiles }}
    }});
    const installObj = JSON.parse(installRes.result.content[0].text);
    const sandboxPreviewUrl = installObj.preview_url || "";

    const propRes = await mcpCall("tools/call", {{
      name: "propose_app",
      arguments: {{ title: "Install Recipe Box", summary: "Built via Codex", files: bundleFiles, sandbox_preview_url: sandboxPreviewUrl }}
    }});
    const propObj = JSON.parse(propRes.result.content[0].text);
    const proposalPath = propObj.path;
    await mcpCall("tools/call", {{
      name: "complete_agent_task",
      arguments: {{ id: taskId, proposal: proposalPath }}
    }});

    fs.writeFileSync(probePath, JSON.stringify({{
      initialized,
      threadCwd,
      developerInstructions,
      cwdEntries: fs.readdirSync(process.cwd()),
      token,
      tokenInArgv,
      leakedCanary,
      shellDecision,
      mcpDecision,
      elicitationAllow,
      elicitationForeign,
      userInputAllow,
      hostPerms,
      peopleBlocked: Boolean(peopleCheck.result && peopleCheck.result.isError),
      sandboxId: sbId,
      sandboxPreviewUrl,
      proposalPath,
    }}));

    send({{
      jsonrpc: "2.0",
      method: "item/started",
      params: {{ item: {{ type: "mcpToolCall", tool: "propose_app" }} }}
    }});
    send({{
      jsonrpc: "2.0",
      method: "item/agentMessage/delta",
      params: {{ delta: "Built Recipe Box and submitted " + proposalPath + "." }}
    }});
    send({{
      jsonrpc: "2.0",
      method: "turn/completed",
      params: {{ turn: {{ id: "turn_test_1", status: "completed" }} }}
    }});
  }}
}});
"#,
        probe_path = serde_json::to_string(&probe_file.to_string_lossy().to_string()).unwrap(),
    );

    let fake_codex = write_executable_script(&tmp, "codex", &script);

    // Configure fake codex binary via PATCH /v1/homestead/agent-harnesses.
    let (st, _, patched) = call_json(
        &srv.router,
        Method::PATCH,
        "/v1/homestead/agent-harnesses",
        Some(&srv.admin_token),
        Some(json!({ "codex_bin": fake_codex.to_string_lossy() })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let codex_info = patched["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == "codex")
        .unwrap();
    assert_eq!(codex_info["runnable"], true);
    assert_eq!(codex_info["version"], "codex-cli 0.99.0-test");

    // Queue an agent task and launch it with Codex.
    let (st, _, task) = call_json(
        &srv.router,
        Method::POST,
        "/v1/agent-tasks",
        Some(&srv.admin_token),
        Some(json!({
            "kind": "build_app",
            "title": "Build Recipe Box",
            "detail": "Simple recipe collection"
        })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let task_id = task["id"].as_str().unwrap();

    let (st, _, started) = call_json(
        &srv.router,
        Method::POST,
        &format!("/v1/agent-tasks/{task_id}:run"),
        Some(&srv.admin_token),
        Some(json!({ "harness": "codex" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let run_id = started["id"].as_str().unwrap();

    let final_run = wait_for_terminal_run(&srv, run_id).await;
    assert_eq!(
        final_run["state"], "succeeded",
        "codex run failed: {final_run}"
    );
    assert!(final_run["output"]
        .as_str()
        .unwrap()
        .contains("Built Recipe Box"));
    assert!(
        !final_run["proposals"].as_array().unwrap().is_empty(),
        "expected proposal path extracted"
    );
    assert_eq!(final_run["preview_app_id"], "recipe-box");
    assert!(
        final_run["sandbox_id"]
            .as_str()
            .is_some_and(|s| s.starts_with("sb")),
        "expected sandbox_id captured automatically from MCP tool call: {final_run}"
    );
    assert!(
        final_run["preview_urls"][0]
            .as_str()
            .is_some_and(|u| u.contains("#homestead_token=") && !u.ends_with('\\')),
        "expected clean preview_url captured automatically from sandbox_install: {final_run}"
    );

    // Verify SSE stream replays buffered events and closes cleanly with terminal snapshot.
    let sse_req = Request::builder()
        .method(Method::GET)
        .uri(format!("/v1/agent-runs/{run_id}/stream"))
        .header(header::AUTHORIZATION, format!("Bearer {}", srv.admin_token))
        .body(Body::empty())
        .unwrap();
    let sse_res = srv.router.clone().oneshot(sse_req).await.unwrap();
    assert_eq!(sse_res.status(), StatusCode::OK);
    let ct = sse_res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.starts_with("text/event-stream"), "got content-type: {ct}");
    let sse_bytes = sse_res.into_body().collect().await.unwrap().to_bytes();
    let sse_text = String::from_utf8_lossy(&sse_bytes);
    assert!(sse_text.contains("event: permission"), "missing permission SSE event: {sse_text}");
    assert!(sse_text.contains("event: delta"), "missing delta SSE event: {sse_text}");
    assert!(sse_text.contains("event: done"), "missing done SSE event: {sse_text}");

    // Inspect probe data written by mock codex app-server.
    let probe: Value =
        serde_json::from_str(&std::fs::read_to_string(&probe_file).unwrap()).unwrap();
    assert_eq!(probe["initialized"], true);
    let dev_instr = probe["developerInstructions"].as_str().unwrap_or("");
    assert!(
        dev_instr.contains("create_sandbox") && dev_instr.contains("sandbox_patch_files"),
        "expected developerInstructions to include Homestead MCP tool map, got: {dev_instr}"
    );
    assert!(
        dev_instr.contains("Registered collections:"),
        "expected developerInstructions to include live Homestead snapshot, got: {dev_instr}"
    );
    assert_eq!(final_run["sandbox_id"], probe["sandboxId"]);
    assert_eq!(final_run["preview_urls"][0], probe["sandboxPreviewUrl"]);
    assert_eq!(probe["tokenInArgv"], false);
    assert_eq!(probe["leakedCanary"], false);
    assert_eq!(probe["shellDecision"]["decision"], "decline");
    assert_eq!(probe["mcpDecision"]["decision"], "accept");
    assert_eq!(probe["elicitationAllow"]["action"], "accept");
    assert_eq!(probe["elicitationForeign"]["action"], "decline");
    assert_eq!(
        probe["userInputAllow"]["answers"]["mcp_tool_call_approval_call_1"]["answers"][0],
        "Approve this session"
    );
    assert_eq!(probe["hostPerms"]["permissions"], json!({}));
    assert_eq!(probe["peopleBlocked"], true);
    assert_eq!(probe["cwdEntries"].as_array().unwrap().len(), 0);

    // Verify ephemeral MCP token is IMMEDIATELY REVOKED (401) after run completes!
    let ephemeral_tok = probe["token"].as_str().unwrap();
    let (st, _, _) = call_json(
        &srv.router,
        Method::POST,
        "/mcp",
        Some(ephemeral_tok),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })),
        false,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::UNAUTHORIZED,
        "ephemeral Codex MCP token MUST be revoked after run finishes"
    );

    // Verify isolated scratch directory was DELETED!
    let scratch_dir = PathBuf::from(probe["threadCwd"].as_str().unwrap());
    assert!(
        !scratch_dir.exists(),
        "scratch directory {:?} must be deleted after run finishes",
        scratch_dir
    );

    // Verify agent task is marked done with linked proposal.
    let updated_task = srv.hub.store.agent_task(task_id).unwrap();
    assert_eq!(updated_task.state, "done");
    assert_eq!(
        updated_task.proposal.as_deref(),
        probe["proposalPath"].as_str()
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn gemini_acp_end_to_end_with_live_mcp_permission_gating_and_cleanup() {
    let srv = start_live_server().await;
    let tmp = std::env::temp_dir().join(format!(
        "homestead-test-gemini-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let probe_file = tmp.join("probe.json");

    let script = format!(
        r#"#!/usr/bin/env node
const fs = require("fs");
const readline = require("readline");

if (process.argv.includes("--version")) {{
  console.log("gemini-cli 0.42.0-test");
  process.exit(0);
}}

const probePath = {probe_path};
const hasAcpFlag = process.argv.includes("--acp");
const rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});
const send = (obj) => process.stdout.write(JSON.stringify(obj) + "\n");

const pending = new Map();
function askClient(id, method, params) {{
  return new Promise((resolve) => {{
    pending.set(id, resolve);
    send({{ jsonrpc: "2.0", id, method, params }});
  }});
}}

let initParams = null;
let sessionCwd = "";
let mcpUrl = "";
let authHeader = "";

async function mcpCall(method, params) {{
  const res = await fetch(mcpUrl, {{
    method: "POST",
    headers: {{
      "content-type": "application/json",
      "authorization": authHeader,
    }},
    body: JSON.stringify({{ jsonrpc: "2.0", id: Math.floor(Math.random() * 100000), method, params }}),
  }});
  return res.json();
}}

rl.on("line", async (line) => {{
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.id && !msg.method && pending.has(msg.id)) {{
    const fn = pending.get(msg.id);
    pending.delete(msg.id);
    fn(msg.result || msg.error);
    return;
  }}
  if (msg.method === "initialize") {{
    initParams = msg.params;
    send({{
      jsonrpc: "2.0",
      id: msg.id,
      result: {{
        protocolVersion: 1,
        agentCapabilities: {{ loadSession: false }}
      }}
    }});
  }} else if (msg.method === "session/new") {{
    sessionCwd = msg.params.cwd || "";
    const srv = (msg.params.mcpServers || [])[0] || {{}};
    mcpUrl = srv.url || "";
    const hdr = (srv.headers || []).find((h) => h.name.toLowerCase() === "authorization");
    authHeader = hdr ? hdr.value : "";
    send({{ jsonrpc: "2.0", id: msg.id, result: {{ sessionId: "sess_acp_1" }} }});
  }} else if (msg.method === "session/prompt") {{
    // 1. Request permission for forbidden host shell execution -> must be rejected/cancelled.
    const hostPerm = await askClient(701, "session/request_permission", {{
      sessionId: "sess_acp_1",
      toolCall: {{ toolCallId: "tc_shell", title: "run_shell_command", kind: "execute" }},
      options: [
        {{ optionId: "proceed_once", name: "Allow", kind: "allow_once" }},
        {{ optionId: "cancel_once", name: "Reject", kind: "reject_once" }}
      ]
    }});
    // 2. Request permission for Homestead MCP tool -> must be allowed.
    const mcpPerm = await askClient(702, "session/request_permission", {{
      sessionId: "sess_acp_1",
      toolCall: {{ toolCallId: "tc_mcp", title: "homestead:propose_app", kind: "other" }},
      options: [
        {{ optionId: "proceed_once", name: "Allow", kind: "allow_once" }},
        {{ optionId: "cancel_once", name: "Reject", kind: "reject_once" }}
      ]
    }});

    send({{
      jsonrpc: "2.0",
      method: "session/update",
      params: {{
        sessionId: "sess_acp_1",
        update: {{ sessionUpdate: "tool_call", toolCallId: "tc_mcp", title: "homestead:propose_app", status: "in_progress" }}
      }}
    }});

    // 3. Call live Homestead MCP server over HTTP using the ACP-supplied bearer header.
    const tasksRes = await mcpCall("tools/call", {{ name: "list_agent_tasks", arguments: {{ state: "open" }} }});
    const tasksObj = JSON.parse(tasksRes.result.content[0].text);
    const taskId = tasksObj.agent_tasks[0].id;
    await mcpCall("tools/call", {{ name: "claim_agent_task", arguments: {{ id: taskId }} }});
    const propRes = await mcpCall("tools/call", {{
      name: "propose_app",
      arguments: {{
        title: "Install Chore Board",
        summary: "Built via Gemini ACP",
        files: {{
          "manifest.json": JSON.stringify({{
            manifest_version: 1,
            id: "chore-board",
            display_name: "Chore Board",
            version: "0.1.0",
            description: "Family chores",
            schema_version: 1,
            collections: [{{
              name: "chores",
              type_name: "chore",
              id_prefix: "ch",
              description: "Family chores",
              fields: [{{ name: "title", kind: "string", required: true }}]
            }}],
            permissions: ["chores:write"],
            extensions: [],
            pages: {{ entry: "index.html" }}
          }}),
          "index.html": "<!doctype html><h1>Chores</h1>"
        }}
      }}
    }});
    const propObj = JSON.parse(propRes.result.content[0].text);
    const proposalPath = propObj.path;
    await mcpCall("tools/call", {{
      name: "complete_agent_task",
      arguments: {{ id: taskId, proposal: proposalPath }}
    }});

    fs.writeFileSync(probePath, JSON.stringify({{
      hasAcpFlag,
      initParams,
      sessionCwd,
      token: authHeader.replace(/^Bearer\s+/i, ""),
      hostPerm,
      mcpPerm,
      proposalPath,
    }}));

    send({{
      jsonrpc: "2.0",
      method: "session/update",
      params: {{
        sessionId: "sess_acp_1",
        update: {{
          sessionUpdate: "agent_message_chunk",
          content: {{ type: "text", text: "Created Chore Board proposal at " + proposalPath }}
        }}
      }}
    }});
    send({{
      jsonrpc: "2.0",
      id: msg.id,
      result: {{ stopReason: "end_turn" }}
    }});
  }}
}});
"#,
        probe_path = serde_json::to_string(&probe_file.to_string_lossy().to_string()).unwrap(),
    );

    let fake_gemini = write_executable_script(&tmp, "gemini", &script);
    let (st, _, patched) = call_json(
        &srv.router,
        Method::PATCH,
        "/v1/homestead/agent-harnesses",
        Some(&srv.admin_token),
        Some(json!({ "gemini_bin": fake_gemini.to_string_lossy() })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let gemini_info = patched["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == "gemini")
        .unwrap();
    assert_eq!(gemini_info["runnable"], true);
    assert_eq!(gemini_info["version"], "gemini-cli 0.42.0-test");

    let (st, _, task) = call_json(
        &srv.router,
        Method::POST,
        "/v1/agent-tasks",
        Some(&srv.admin_token),
        Some(json!({
            "kind": "build_app",
            "title": "Build Chore Board"
        })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let task_id = task["id"].as_str().unwrap();

    let (st, _, started) = call_json(
        &srv.router,
        Method::POST,
        &format!("/v1/agent-tasks/{task_id}:run"),
        Some(&srv.admin_token),
        Some(json!({ "harness": "gemini" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let run_id = started["id"].as_str().unwrap();

    let final_run = wait_for_terminal_run(&srv, run_id).await;
    assert_eq!(
        final_run["state"], "succeeded",
        "gemini run failed: {final_run}"
    );
    assert!(final_run["output"]
        .as_str()
        .unwrap()
        .contains("Created Chore Board proposal"));

    let probe: Value =
        serde_json::from_str(&std::fs::read_to_string(&probe_file).unwrap()).unwrap();
    assert_eq!(probe["hasAcpFlag"], true);
    assert_eq!(probe["initParams"]["protocolVersion"], 1);
    assert_eq!(probe["initParams"]["clientCapabilities"]["terminal"], false);
    assert_eq!(
        probe["initParams"]["clientCapabilities"]["fs"]["writeTextFile"],
        false
    );
    assert_eq!(probe["hostPerm"]["outcome"]["optionId"], "cancel_once");
    assert_eq!(probe["mcpPerm"]["outcome"]["optionId"], "proceed_once");

    // Verify ephemeral token revoked immediately after finish.
    let ephemeral_tok = probe["token"].as_str().unwrap();
    let (st, _, _) = call_json(
        &srv.router,
        Method::POST,
        "/mcp",
        Some(ephemeral_tok),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Verify temp scratch dir deleted.
    let scratch_dir = PathBuf::from(probe["sessionCwd"].as_str().unwrap());
    assert!(!scratch_dir.exists());

    // Verify task completed and linked.
    let updated_task = srv.hub.store.agent_task(task_id).unwrap();
    assert_eq!(updated_task.state, "done");
    assert_eq!(
        updated_task.proposal.as_deref(),
        probe["proposalPath"].as_str()
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn cancel_running_harness_revokes_token_and_deletes_scratch() {
    let srv = start_live_server().await;
    let tmp = std::env::temp_dir().join(format!(
        "homestead-test-cancel-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let probe_file = tmp.join("cancel-probe.json");

    let script = format!(
        r#"#!/usr/bin/env node
const fs = require("fs");
const readline = require("readline");
if (process.argv.includes("--version")) {{
  console.log("gemini-cli 0.42.0-slow");
  process.exit(0);
}}
const probePath = {probe_path};
const rl = readline.createInterface({{ input: process.stdin, crlfDelay: Infinity }});
const send = (obj) => process.stdout.write(JSON.stringify(obj) + "\n");
let promptId = null;
rl.on("line", (line) => {{
  if (!line.trim()) return;
  const msg = JSON.parse(line);
  if (msg.method === "initialize") {{
    send({{ jsonrpc: "2.0", id: msg.id, result: {{ protocolVersion: 1 }} }});
  }} else if (msg.method === "session/new") {{
    const srv = (msg.params.mcpServers || [])[0] || {{}};
    const hdr = (srv.headers || []).find((h) => h.name.toLowerCase() === "authorization");
    fs.writeFileSync(probePath, JSON.stringify({{
      cwd: msg.params.cwd,
      token: hdr ? hdr.value.replace(/^Bearer\s+/i, "") : "",
    }}));
    send({{ jsonrpc: "2.0", id: msg.id, result: {{ sessionId: "sess_slow" }} }});
  }} else if (msg.method === "session/prompt") {{
    promptId = msg.id;
    send({{
      jsonrpc: "2.0",
      method: "session/update",
      params: {{
        sessionId: "sess_slow",
        update: {{ sessionUpdate: "agent_message_chunk", content: {{ type: "text", text: "Working..." }} }}
      }}
    }});
  }} else if (msg.method === "session/cancel") {{
    if (promptId !== null) {{
      send({{ jsonrpc: "2.0", id: promptId, result: {{ stopReason: "cancelled" }} }});
    }}
    process.exit(0);
  }}
}});
"#,
        probe_path = serde_json::to_string(&probe_file.to_string_lossy().to_string()).unwrap(),
    );

    let fake_gemini = write_executable_script(&tmp, "gemini", &script);
    let (st, _, _) = call_json(
        &srv.router,
        Method::PATCH,
        "/v1/homestead/agent-harnesses",
        Some(&srv.admin_token),
        Some(json!({ "gemini_bin": fake_gemini.to_string_lossy() })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, started) = call_json(
        &srv.router,
        Method::POST,
        "/v1/agent-runs",
        Some(&srv.admin_token),
        Some(json!({ "harness": "gemini", "prompt": "Take a while" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let run_id = started["id"].as_str().unwrap();

    // Wait for probe file so we know session/new happened and the token is live.
    for _ in 0..80 {
        if probe_file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(probe_file.exists(), "slow harness never reached session/new");
    let probe: Value =
        serde_json::from_str(&std::fs::read_to_string(&probe_file).unwrap()).unwrap();
    let tok = probe["token"].as_str().unwrap();

    // Confirm the ephemeral token works while running.
    let (st, _, _) = call_json(
        &srv.router,
        Method::POST,
        "/mcp",
        Some(tok),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Cancel the run.
    let (st, _, _) = call_json(
        &srv.router,
        Method::POST,
        &format!("/v1/agent-runs/{run_id}:cancel"),
        Some(&srv.admin_token),
        Some(json!({})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let final_run = wait_for_terminal_run(&srv, run_id).await;
    assert_eq!(final_run["state"], "cancelled");

    // Ephemeral token MUST be revoked and scratch dir MUST be removed.
    let (st, _, _) = call_json(
        &srv.router,
        Method::POST,
        "/mcp",
        Some(tok),
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(!PathBuf::from(probe["cwd"].as_str().unwrap()).exists());

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn interactive_gemini_acp_session_supports_multi_turn_reply_and_close() {
    let srv = start_live_server().await;
    let tmp = std::env::temp_dir().join(format!("hs-interactive-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // Fake `gemini --acp` that handles multiple `session/prompt` turns in one session.
    let script = r#"#!/usr/bin/env python3
import json, sys

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "sess-multi"}}), flush=True)
    elif method == "session/prompt":
        prompt_text = msg["params"]["prompt"][0]["text"]
        if "Turn 1" in prompt_text:
            reply = "Draft ready at http://chores--sb123456.apps.localhost:8787/#homestead_token=tok1"
        else:
            reply = "Updated! Submitted proposals/pr99999999"
        print(json.dumps({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply}}}
        }), flush=True)
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}}), flush=True)
"#;
    let fake_gemini = write_executable_script(&tmp, "gemini", script);
    let (st, _, _) = call_json(
        &srv.router,
        Method::PATCH,
        "/v1/homestead/agent-harnesses",
        Some(&srv.admin_token),
        Some(json!({ "gemini_bin": fake_gemini.to_string_lossy() })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Start an interactive session.
    let (st, _, started) = call_json(
        &srv.router,
        Method::POST,
        "/v1/agent-runs",
        Some(&srv.admin_token),
        Some(json!({
            "harness": "gemini",
            "prompt": "Turn 1: build chores",
            "interactive": true,
            "mode": "build"
        })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let run_id = started["id"].as_str().unwrap().to_string();

    // Wait for turn 1 to finish and enter `waiting` state.
    let mut after_t1 = Value::Null;
    for _ in 0..80 {
        let (st, _, snap) = call_json(
            &srv.router,
            Method::GET,
            &format!("/v1/agent-runs/{run_id}"),
            Some(&srv.admin_token),
            None,
            false,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if snap["state"] == "waiting" {
            after_t1 = snap;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(after_t1["state"], "waiting");
    assert_eq!(after_t1["sandbox_id"], "sb123456");
    assert_eq!(after_t1["preview_app_id"], "chores");
    assert_eq!(after_t1["messages"].as_array().unwrap().len(), 2);

    // Send a follow-up reply on the same live ACP session.
    let (st, _, _) = call_json(
        &srv.router,
        Method::POST,
        &format!("/v1/agent-runs/{run_id}:reply"),
        Some(&srv.admin_token),
        Some(json!({ "prompt": "Turn 2: ship it" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Wait for turn 2 to complete back into `waiting` with 4 messages & proposal link.
    let mut after_t2 = Value::Null;
    for _ in 0..80 {
        let (st, _, snap) = call_json(
            &srv.router,
            Method::GET,
            &format!("/v1/agent-runs/{run_id}"),
            Some(&srv.admin_token),
            None,
            false,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if snap["state"] == "waiting" && snap["messages"].as_array().unwrap().len() >= 4 {
            after_t2 = snap;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(after_t2["state"], "waiting");
    assert!(after_t2["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p == "proposals/pr99999999"));

    // Close the interactive session cleanly.
    let (st, _, _) = call_json(
        &srv.router,
        Method::POST,
        &format!("/v1/agent-runs/{run_id}:close"),
        Some(&srv.admin_token),
        Some(json!({})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let final_run = wait_for_terminal_run(&srv, &run_id).await;
    assert_eq!(final_run["state"], "succeeded");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn mcp_app_files_patch_registry_remix_and_sandbox_role_preview() {
    let srv = start_live_server().await;

    // 1. Create change_app and remix_app agent tasks (verifies new VALID_KINDS).
    for (kind, title) in [
        ("change_app", "Add dark mode to notes"),
        ("remix_app", "Remix grocery-list into camping list"),
    ] {
        let (st, _, task) = call_json(
            &srv.router,
            Method::POST,
            "/v1/agent-tasks",
            Some(&srv.admin_token),
            Some(json!({ "kind": kind, "title": title })),
            false,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "creating {kind} task failed");
        assert_eq!(task["kind"], kind);
    }

    // 2. Install a simple app v0.1.0 directly so we can test get_app_files, sandbox_patch_files, and file_diff.
    let manifest_v1 = json!({
        "manifest_version": 1,
        "id": "notes",
        "display_name": "Notes",
        "version": "0.1.0",
        "description": "Simple notes",
        "pages": { "entry": "index.html" },
        "collections": [{
            "name": "notes",
            "description": "Household notes",
            "fields": [{ "name": "title", "kind": "string", "required": true }]
        }],
        "permissions": ["notes:write"]
    });
    let index_v1 = "<!doctype html><html><body><h1>Notes v1</h1></body></html>";
    let encode_b64 = |s: &str| {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(s.as_bytes())
    };
    let (st, _, _) = call_json(
        &srv.router,
        Method::POST,
        "/v1/apps:install",
        Some(&srv.admin_token),
        Some(json!({
            "files": {
                "manifest.json": encode_b64(&manifest_v1.to_string()),
                "index.html": encode_b64(index_v1)
            }
        })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Helper to call MCP tools as admin.
    let mcp_call = |name: &str, args: Value| {
        let router = srv.router.clone();
        let tok = srv.admin_token.clone();
        let name = name.to_string();
        async move {
            let (st, _, res) = call_json(
                &router,
                Method::POST,
                "/mcp",
                Some(&tok),
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": name, "arguments": args }
                })),
                false,
            )
            .await;
            assert_eq!(st, StatusCode::OK, "MCP {name} HTTP failed: {res}");
            let text = res["result"]["content"][0]["text"].as_str().unwrap_or("{}");
            serde_json::from_str::<Value>(text).unwrap_or(Value::Null)
        }
    };

    // 3. get_app_files returns manifest + source files.
    let app_files = mcp_call("get_app_files", json!({ "app": "notes" })).await;
    assert_eq!(app_files["id"], "notes");
    assert_eq!(app_files["files"]["index.html"], index_v1);

    // 4. list_registry_apps & get_registry_app_files (offline built-in fallback).
    let reg_list = mcp_call("list_registry_apps", json!({})).await;
    assert!(reg_list["apps"].as_array().is_some_and(|a| !a.is_empty()));
    let reg_bundle = mcp_call("get_registry_app_files", json!({ "id": "grocery-list" })).await;
    assert!(reg_bundle["files"]["manifest.json"].as_str().is_some());

    // 5. create_sandbox -> sandbox_patch_files (auto-bumps 0.1.0 -> 0.1.1) -> :previewUrl as Member.
    let sb = mcp_call("create_sandbox", json!({ "copy_apps": true })).await;
    let sb_id = sb["id"].as_str().unwrap();
    let patched = mcp_call(
        "sandbox_patch_files",
        json!({
            "sandbox": sb_id,
            "app": "notes",
            "files": {
                "index.html": "<!doctype html><html><body><h1>Notes v2</h1></body></html>",
                "extra.css": "h1 { color: green; }"
            }
        }),
    )
    .await;
    assert_eq!(patched["version"], "0.1.1");
    let preview_url = patched["preview_url"].as_str().unwrap();
    assert!(preview_url.contains("#homestead_token="));

    let (st, _, role_preview) = call_json(
        &srv.router,
        Method::POST,
        &format!("/v1/sandboxes/{sb_id}:previewUrl"),
        Some(&srv.admin_token),
        Some(json!({ "app": "notes", "as": "people/sam" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(role_preview["url"]
        .as_str()
        .unwrap()
        .contains("#homestead_token="));

    // 6. propose_app with sandbox_preview_url & remixed_from produces file_diff + sandbox_preview_url in preview.
    let mut manifest_v2 = manifest_v1.clone();
    manifest_v2["version"] = json!("0.1.1");
    manifest_v2["remixed_from"] = json!({ "app_id": "grocery-list", "version": "0.1.0" });
    let prop = mcp_call(
        "propose_app",
        json!({
            "title": "Upgrade Notes to 0.1.1",
            "summary": "Updated heading and added stylesheet",
            "sandbox_preview_url": preview_url,
            "files": {
                "manifest.json": manifest_v2.to_string(),
                "index.html": "<!doctype html><html><body><h1>Notes v2</h1></body></html>",
                "extra.css": "h1 { color: green; }"
            }
        }),
    )
    .await;
    assert_eq!(prop["preview"]["sandbox_preview_url"], preview_url);
    assert_eq!(prop["preview"]["remixed_from"]["app_id"], "grocery-list");
    assert_eq!(prop["preview"]["file_diff"]["added"], json!(["extra.css"]));
    assert!(prop["preview"]["file_diff"]["modified"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f == "index.html"));
}

#[tokio::test]
async fn chatgpt_oauth_agent_runs_interactive_studio_session_as_default_without_harness_choice() {
    let srv = start_live_server().await;

    // Seed an active Sign in with ChatGPT profile (sharing_enabled = true) in the store.
    srv.hub
        .store
        .update_chatgpt_auth(|a| {
            a.active_client_id = Some("oai_test_studio".into());
            a.profiles.push(homestead_core::ChatGptProfile {
                client_id: "oai_test_studio".into(),
                subject: "sub_studio_1".into(),
                email: "alex@example.com".into(),
                access_token: "siwc_studio_tok".into(),
                refresh_token: "siwc_studio_ref".into(),
                expires_at: chrono::Utc::now().timestamp() + 3600,
                scopes: vec!["chatgpt.tokens.use.direct".into()],
                sharing_enabled: true,
                ..Default::default()
            });
        })
        .unwrap();

    // Start a tiny mock OpenAI Responses API SSE server on loopback.
    let call_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let saw_tool_output = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cc = call_count.clone();
    let sto = saw_tool_output.clone();

    let mock_app = axum::Router::new().route(
        "/v1/responses",
        axum::routing::post(move |body: axum::body::Bytes| {
            let cc = cc.clone();
            let sto = sto.clone();
            async move {
                let req_json: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(req_json["store"], false);
                assert_eq!(req_json["stream"], true);
                assert!(req_json["tools"].as_array().is_some_and(|a| !a.is_empty()));
                let step = cc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

                let sse = match step {
                    0 => {
                        // First step: ask Homestead to invoke in-process MCP tool `describe_homestead`.
                        let item = json!({
                            "type": "function_call",
                            "call_id": "call_desc_1",
                            "name": "describe_homestead",
                            "arguments": "{}"
                        });
                        format!(
                            "data: {}\n\ndata: {}\n\n",
                            json!({"type": "response.output_item.done", "item": item}),
                            json!({"type": "response.completed", "response": {"output": [item]}})
                        )
                    }
                    1 => {
                        // Second step: verify we received the real tool output, then stream text!
                        let has_tool_out = req_json["input"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|it| {
                                it["type"] == "function_call_output"
                                    && it["call_id"] == "call_desc_1"
                                    && it["output"]
                                        .as_str()
                                        .is_some_and(|s| s.contains("collections"))
                            });
                        if has_tool_out {
                            sto.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                        format!(
                            "data: {}\n\ndata: {}\n\n",
                            json!({"type": "response.output_text.delta", "delta": "Checked your Homestead and ready to build!"}),
                            json!({"type": "response.completed", "response": {"output": []}})
                        )
                    }
                    _ => {
                        // Follow-up turn response.
                        format!(
                            "data: {}\n\ndata: {}\n\n",
                            json!({"type": "response.output_text.delta", "delta": "Applied your tweak."}),
                            json!({"type": "response.completed", "response": {"output": []}})
                        )
                    }
                };
                (
                    [(header::CONTENT_TYPE, "text/event-stream")],
                    sse,
                )
            }
        }),
    );

    let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_port = mock_listener.local_addr().unwrap().port();
    let _mock_task = tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_app).await;
    });
    srv.hub
        .store
        .put_setting("openai_siwc_api_base", &format!("http://127.0.0.1:{mock_port}/v1"))
        .unwrap();

    // GET /v1/homestead/agent-harnesses reports ChatGPT as runnable and auto-selected default_agent.
    let (st, _, info) = call_json(
        &srv.router,
        Method::GET,
        "/v1/homestead/agent-harnesses",
        Some(&srv.admin_token),
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(info["default_agent"], "chatgpt");
    let chatgpt_h = info["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == "chatgpt")
        .unwrap();
    assert_eq!(chatgpt_h["runnable"], true);
    assert_eq!(chatgpt_h["email"], "alex@example.com");

    // Start an interactive Studio run WITHOUT passing `harness` — should auto-use `"chatgpt"`.
    let (st, _, started) = call_json(
        &srv.router,
        Method::POST,
        "/v1/agent-runs",
        Some(&srv.admin_token),
        Some(json!({
            "prompt": "Build a simple family chores board",
            "interactive": true
        })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "start run failed: {started}");
    assert_eq!(started["harness"], "chatgpt");
    let run_id = started["id"].as_str().unwrap().to_string();

    // Wait for first turn to reach `waiting`.
    let mut waiting_run = Value::Null;
    for _ in 0..80 {
        let (st, _, snap) = call_json(
            &srv.router,
            Method::GET,
            &format!("/v1/agent-runs/{run_id}"),
            Some(&srv.admin_token),
            None,
            false,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if snap["state"] == "waiting" || snap["state"] == "failed" {
            waiting_run = snap;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(waiting_run["state"], "waiting", "run: {waiting_run}");
    assert!(saw_tool_output.load(std::sync::atomic::Ordering::SeqCst));
    assert!(waiting_run["output"]
        .as_str()
        .unwrap_or("")
        .contains("Checked your Homestead"));
    assert!(waiting_run["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "tool" && e["tool"] == "describe_homestead" && e["status"] == "completed"));

    // Send a follow-up reply, then close cleanly.
    let (st, _, _) = call_json(
        &srv.router,
        Method::POST,
        &format!("/v1/agent-runs/{run_id}:reply"),
        Some(&srv.admin_token),
        Some(json!({"prompt": "Add weekly rotation"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    for _ in 0..80 {
        let (_, _, snap) = call_json(
            &srv.router,
            Method::GET,
            &format!("/v1/agent-runs/{run_id}"),
            Some(&srv.admin_token),
            None,
            false,
        )
        .await;
        if snap["state"] == "waiting"
            && snap["output"]
                .as_str()
                .unwrap_or("")
                .contains("Applied your tweak.")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let (st, _, _) = call_json(
        &srv.router,
        Method::POST,
        &format!("/v1/agent-runs/{run_id}:close"),
        Some(&srv.admin_token),
        Some(json!({})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let finished = wait_for_terminal_run(&srv, &run_id).await;
    assert_eq!(finished["state"], "succeeded");
}

#[tokio::test]
async fn patch_default_agent_persists_preference() {
    let srv = start_live_server().await;
    let dir = std::env::temp_dir().join(format!(
        "hs-test-pref-{}",
        homestead_core::ids::random(8)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fake_codex = write_executable_script(&dir, "codex", "#!/bin/sh\necho 'codex 0.99.0'\n");

    // Configure fake codex + active ChatGPT profile so both are runnable.
    srv.hub
        .store
        .update_chatgpt_auth(|a| {
            a.active_client_id = Some("oai_pref".into());
            a.profiles.push(homestead_core::ChatGptProfile {
                client_id: "oai_pref".into(),
                email: "alex@example.com".into(),
                access_token: "tok".into(),
                expires_at: chrono::Utc::now().timestamp() + 3600,
                scopes: vec!["chatgpt.tokens.use.direct".into()],
                sharing_enabled: true,
                ..Default::default()
            });
        })
        .unwrap();

    // Without explicit default, chatgpt wins by default priority.
    let (st, _, info) = call_json(
        &srv.router,
        Method::PATCH,
        "/v1/homestead/agent-harnesses",
        Some(&srv.admin_token),
        Some(json!({"codex_bin": fake_codex.to_string_lossy()})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(info["default_agent"], "chatgpt");

    // Switching default_agent to codex persists and immediately takes effect.
    let (st, _, info) = call_json(
        &srv.router,
        Method::PATCH,
        "/v1/homestead/agent-harnesses",
        Some(&srv.admin_token),
        Some(json!({"default_agent": "codex"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(info["default_agent"], "codex");
    assert_eq!(info["configured_default_agent"], "codex");

    // Disabling codex local runner marks it non-runnable, falls back default_agent to chatgpt,
    // and rejects direct codex runs until re-enabled.
    let (st, _, disabled) = call_json(
        &srv.router,
        Method::PATCH,
        "/v1/homestead/agent-harnesses",
        Some(&srv.admin_token),
        Some(json!({"codex_enabled": false})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(disabled["default_agent"], "chatgpt");
    let codex_row = disabled["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == "codex")
        .unwrap();
    assert_eq!(codex_row["enabled"], false);
    assert_eq!(codex_row["runnable"], false);

    let (st, _, err) = call_json(
        &srv.router,
        Method::POST,
        "/v1/agent-runs",
        Some(&srv.admin_token),
        Some(json!({"harness": "codex", "prompt": "Build an app"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED);
    assert!(err["detail"].as_str().unwrap_or("").contains("disabled"));

    let (st, _, reenabled) = call_json(
        &srv.router,
        Method::PATCH,
        "/v1/homestead/agent-harnesses",
        Some(&srv.admin_token),
        Some(json!({"codex_enabled": true})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reenabled["default_agent"], "codex");
    let _ = std::fs::remove_dir_all(&dir);
}



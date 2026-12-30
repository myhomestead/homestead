# Embedding Homestead in Rust

You can embed Homestead inside your own Rust server binary using the `homestead-server` crate (`Homestead`, `HomesteadBuilder`, `HomesteadConfig`, `HomesteadHandle`).

In-process routes, hooks, Custom Actions, and MCP extensions run through the same SQLite store, Permissions v2 CEL engine, Proposal gate, and transactional outbox as HTTP and MCP clients, with no network serialization overhead.

---

## Add dependencies

```toml
[dependencies]
homestead-server = "0.3"
homestead-core = "0.3"
tokio = { version = "1", features = ["full"] }
```

### Design rules

- **One SQLite database.** Store extension data in Homestead collections and blobs inside the same SQLite database instead of opening a second file. You keep one encrypted backup, one change feed, one FTS5 search index, and one permission engine.
- **Permission-checked calls.** Every `HomesteadHandle::records()` method takes `&Principal` and enforces policies, hooks, guardrails, and proposals just like external HTTP callers.
- **Explicit extension traits.** Register custom Axum routes, in-process hooks, local Custom Actions, and extra MCP tools and resources through `Homestead::builder(...)`.

---

## Quick start (`Homestead::builder`)

```rust
use std::sync::Arc;
use homestead_server::{
    ActionScope, Homestead, HomesteadConfig, HomesteadHandle, HookEvent, LocalActionSpec,
    SignupMode,
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8787").await?;

    let server = Homestead::builder(
        HomesteadConfig::open("./data/homestead.db", "http://localhost:8787"),
    )
    .with_default_signup_mode(SignupMode::InviteOnly)
    .with_collection_preset(my_collection_spec())
    .with_group_preset("team", "Team", "Core team members")
    .with_capability("custom_feature", true)
    .on_before_hook(
        "guard-invoices",
        "invoices",
        HookEvent::BeforeUpdate,
        Arc::new(InvoiceGuard),
    )
    .on_after_change(Arc::new(AuditObserver))
    .with_local_action(
        LocalActionSpec::new("reconcile", ActionScope::Collection)
            .collection("invoices")
            .description("Reconcile unpaid invoices")
            .allow_cel("actor.is_authenticated == true"),
        Arc::new(ReconcileAction),
    )
    .with_router(|hs: HomesteadHandle| my_router(hs))
    .with_host_fallback(|hs: HomesteadHandle| my_host_router(hs))
    .with_request_interceptor(Arc::new(my_interceptor))
    .with_blob_authorizer(Arc::new(my_blob_auth))
    .with_mcp_extension(Arc::new(MyMcpExtension))
    .on_schema_change(|hs: HomesteadHandle| {
        // React when collections change
        let _ = hs;
    })
    .on_start(|hs: HomesteadHandle| {
        Box::pin(async move {
            // Spawn background tasks using `hs`
            let _ = hs;
        })
    })
    .build()?;

    server.serve(listener).await?;
    Ok(())
}
```

---

## `HomesteadHandle` runtime facade

`HomesteadHandle` is `Arc`-backed and cheap to clone. It exposes permission-checked facades for custom Axum routes, hooks, and background tasks:

| Facade | Key methods |
| --- | --- |
| `hs.records()` | `get`, `list`, `create`, `update`, `delete`, `undelete`, `search`, `links`, `create_link`, `delete_link` (all parameterized by `&Principal`) |
| `hs.collections()` | `list`, `get`, `register`, `update`, `delete` |
| `hs.auth()` | `authenticate_headers`, `authenticate_token`, `resolve_actor`, `issue_token`, `create_group`, `add_group_member` |
| `hs.blobs()` | `get`, `list`, `delete` |
| `hs.automation()` | `create_worker`, `list_workers`, `create_hook`, `update_hook`, `delete_hook`, `create_action`, `update_action`, `delete_action`, `list_invocations`, `replay_invocation` |
| `hs.events()` | `subscribe()` returns an in-process broadcast receiver for committed change events |
| `hs.server()` | `origin()`, `local_origin()`, `capabilities()` |

---

## Extension traits

| Trait | Role |
| --- | --- |
| **`LocalBeforeHook`** | Synchronous in-process `before_create`, `before_update`, or `before_delete` hook returning `BeforeHookDecision::{Allow, Mutate, Reject, RequireProposal}`. |
| **`LocalAfterChangeHook`** | Asynchronous post-commit observer receiving committed `RecordEvent` snapshots. |
| **`LocalActionHandler`** | In-process typed Custom Action evaluated with Permissions v2 CEL (`allow_cel`, `require_proposal_cel`) and exposed on REST, OpenAPI 3.1, and MCP. |
| **`McpExtension`** | Contributes extra MCP tools, resources, resource readers, prompts, and instructions to `/mcp`. |

---

## Next steps

<!-- cards:start -->
- [How Homestead works](how-it-works.md): Read the workspace crate map and request lifecycle.
- [Hooks, actions, and schedules](automation.md): Combine in-process Rust hooks with Pull Workers and built-in AI.
- [Going to production](production.md): Deploy your custom Rust binary behind Caddy or `systemd`.
<!-- cards:end -->

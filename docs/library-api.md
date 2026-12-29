# Embedding Homestead in Rust (`homestead-server`)

You can embed Homestead directly inside your own Rust application using `homestead-server`'s public builder and facade API (`Homestead`, `HomesteadBuilder`, `HomesteadConfig`, `HomesteadHandle`). Embedded extensions run through the exact same Permissions v2 engine, `before_*` hooks, Proposal gate, and transactional `after_*` outbox as HTTP and MCP requests.

---

## 1. Design Principles

- **Single SQLite database:** Store extension data in Homestead collections and blobs inside the same SQLite database—never opening a second DB or bypassing `Store`. One database gives you one encrypted backup, one change feed, one search index, and one permission engine.
- **One security & lifecycle pipeline:** Every call through `HomesteadHandle::records()` is parameterized by `&Principal` and enforces policies, hooks, guardrails, and proposals identically to external callers.
- **Clean extension traits:** Attach custom Axum routes, in-process Rust hooks, local Custom Actions, and extra MCP tools/resources via `Homestead::builder(...)`.

---

## 2. Quick Start (`Homestead::builder`)

```rust
use std::sync::Arc;
use homestead_server::{
    ActionScope, Homestead, HomesteadConfig, HomesteadHandle, HookEvent, LocalActionSpec,
    SignupMode,
};

let server = Homestead::builder(HomesteadConfig::open("./data/homestead.db", "http://localhost:8787"))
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
    .on_schema_change(|hs: HomesteadHandle| { /* refresh generated files */ })
    .on_start(|hs: HomesteadHandle| Box::pin(async move { /* background task */ }))
    .build()?;

server.serve(listener).await?;
```

---

## 3. `HomesteadHandle` Runtime Facade

`HomesteadHandle` is cheaply cloneable (`Arc`-backed) and provides permission-checked facades for your routes, hooks, and background tasks:

- `hs.records()` — `get`, `list`, `create`, `update`, `delete`, `undelete`, `search`, `links`, `create_link`, `delete_link` (always parameterized by `&Principal`).
- `hs.collections()` — `list`, `get`, `register`, `update`, `delete`.
- `hs.auth()` — `authenticate_headers`, `authenticate_token`, `resolve_actor`, `issue_token`, `create_group`, `add_group_member`.
- `hs.blobs()` — `get`, `list`, `delete`.
- `hs.automation()` — `create_worker`, `list_workers`, `create_hook`, `update_hook`, `delete_hook`, `create_action`, `update_action`, `delete_action`, `list_invocations`, `replay_invocation`.
- `hs.events()` — `subscribe()` (in-process change event receiver).
- `hs.server()` — `origin()`, `local_origin()`, `capabilities()`.

---

## 4. Extension Traits

- **`LocalBeforeHook`:** Synchronous in-process `before_create` / `before_update` / `before_delete` hook returning `BeforeHookDecision::{Allow, Mutate, Reject, RequireProposal}`.
- **`LocalAfterChangeHook`:** Asynchronous post-commit observer receiving committed `RecordEvent` snapshots.
- **`LocalActionHandler`:** In-process typed Custom Action evaluated through Permissions v2 CEL (`allow_cel`, `require_proposal_cel`) and exposed automatically across REST, OpenAPI 3.1, and MCP.
- **`McpExtension`:** Contributes additional MCP tools, resources, resource readers, prompts, and instructions to `/mcp`.

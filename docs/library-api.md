# Homestead Public Rust Library API

> **Status:** Implemented (`homestead-server::Homestead`, `HomesteadBuilder`, `HomesteadConfig`, `HomesteadHandle`).
> **Scope:** Public embeddable Rust API (`Homestead`, `HomesteadBuilder`, `HomesteadHandle`, `McpExtension`, `LocalBeforeHook`, `LocalAfterChangeHook`, `LocalActionHandler`) enabling Rust applications to embed and extend Homestead strictly through public, permission-checked interfaces with zero private SQLite or `Hub` access.

## 1. Design Principles

1. **Single-database design:** Extensions store their own structured metadata in **Homestead collections and blobs** inside the single SQLite database—never opening a second SQLite database or reaching into private `rusqlite::Connection` internals. One DB means one encrypted backup, one restore, one change feed, and one Permissions v2 engine.
2. **One security & lifecycle pipeline:** Every record write made through `HomesteadHandle::records()` runs the exact same Permissions v2 CEL engine, `before_*` hooks, AEP-151 Proposal gate, and transactional `after_*` outbox as HTTP and MCP requests.
3. **Clean extension traits:** Custom Axum routes, in-process Rust hooks, typed local Custom Actions, and extra MCP tools/resources attach cleanly through `Homestead::builder(...)`.

## 2. Public API Surface (`homestead_server`)

### 2.1 `Homestead::builder(config)`

```rust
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

### 2.2 `HomesteadHandle` (Public Runtime Facade)

`HomesteadHandle` is cheaply cloneable (`Arc`-backed) and exposes stable, permission-checked facades:

- `hs.records()`: `get`, `list`, `create`, `update`, `delete`, `undelete`, `search`, `links`, `create_link`, `delete_link` — always parameterized by `&Principal` and routed through Permissions v2, hooks, and proposals.
- `hs.collections()`: `list`, `get`, `register`, `update`, `delete`.
- `hs.auth()`: `authenticate_headers`, `authenticate_token`, `resolve_actor`, `issue_token`, `create_group`, `add_group_member`.
- `hs.blobs()`: `get`, `list`, `delete`.
- `hs.automation()`: `create_worker`, `list_workers`, `create_hook`, `update_hook`, `delete_hook`, `create_action`, `update_action`, `delete_action`, `list_invocations`, `replay_invocation`.
- `hs.events()`: `subscribe()` (watch bus receiver).
- `hs.server()`: `origin()`, `local_origin()`, `capabilities()`.

### 2.3 Extension Traits

- **`LocalBeforeHook`:** Synchronous in-process `before_create` / `before_update` / `before_delete` hook returning `BeforeHookDecision::{Allow, Mutate, Reject, RequireProposal}`.
- **`LocalAfterChangeHook`:** Asynchronous post-commit observer receiving committed `RecordEvent` snapshots.
- **`LocalActionHandler`:** In-process typed Custom Action handler evaluated through Permissions v2 CEL (`allow_cel`, `require_proposal_cel`) and exposed across REST, OpenAPI 3.1, and MCP.
- **`McpExtension`:** Contributes additional MCP tools, resources, resource readers, prompts, and instructions to `/mcp` without modifying `crates/server/src/mcp.rs`.

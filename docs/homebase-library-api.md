# Homebase Public Rust Library API

> **Status:** Approved Architecture & Implementation Specification
> **Scope:** Public embeddable Rust API (`homebase_server::Homebase`, `HomebaseBuilder`, `HomebaseHandle`, `McpExtension`, `LocalBeforeHook`, `LocalAfterChangeHook`, `LocalActionHandler`) enabling Homestead and third-party Rust applications to embed and extend Homebase strictly through public, permission-checked interfaces with zero private SQLite or `Hub` access.

---

## 1. Design Principles

1. **Single-database dogfooding:** Extensions (including Homestead) store their own structured metadata in **Homebase collections and blobs** inside the single SQLite database—never opening a second SQLite database or reaching into private `rusqlite::Connection` internals. One DB means one encrypted backup, one restore, one change feed, and one Permissions v2 engine.
2. **Zero host-app leaks in Homebase:** `homebase-server` has no knowledge of Homestead's app bundles, TSX bundler, QuickJS runtime, registry, guest surfaces, or preview sandboxes. All of those attach cleanly through Homebase's public builder API.
3. **One security & lifecycle pipeline:** Every record write made through `HomebaseHandle::records()` runs the exact same Permissions v2 CEL engine, `before_*` hooks, AEP-151 Proposal gate, and transactional `after_*` outbox as HTTP and MCP requests.
4. **In-process Rust hooks alongside Pull Workers & Direct HTTP:** Rust embedders can register native in-process `before_*` hooks, `after_*` observers, and typed Custom Actions that participate in the exact same decision model (`allow`, `mutate`, `reject`, `require_proposal`), OpenAPI 3.1 output, and MCP `tools/list`.

---

## 2. Public Builder & Handle Surface

### 2.1 `Homebase::builder(config)`

```rust
let server = Homebase::builder(HomebaseConfig::open("./data/homebase.db", "http://localhost:8787"))
    // 1. Idempotent startup presets (single SQLite DB)
    .with_default_signup_mode(SignupMode::InviteOnly)
    .with_collection_preset(custom_collection)
    .with_group_preset("admins", "Admins", "Administrators")

    // 2. Public capability flags surfaced on GET /v1/capabilities
    .with_capability("apps", true)

    // 3. In-process synchronous before_* hooks & async post-commit observers
    .on_before_hook("invoices", HookEvent::BeforeCreate, Arc::new(my_validator))
    .on_after_change(Arc::new(my_observer))

    // 4. In-process typed Custom Actions (auto-exposed via REST, OpenAPI 3.1, and MCP)
    .with_local_action(action_spec, Arc::new(my_action))

    // 5. Custom Axum routes & optional host-based routing fallback
    .with_router(|hb: HomebaseHandle| my_router(hb))
    .with_host_fallback(|hb: HomebaseHandle| my_host_router(hb))

    // 6. Custom MCP tools & resources
    .with_mcp_extension(Arc::new(my_mcp_ext))

    // 7. Lifecycle hooks
    .on_schema_change(|hb: HomebaseHandle| { /* refresh generated files */ })
    .on_start(|hb: HomebaseHandle| Box::pin(async move { /* background task */ }))

    .build()?;
```

### 2.2 `HomebaseHandle` (Public Runtime Facade)

`HomebaseHandle` is cheaply cloneable (`Arc`-backed) and exposes only stable, permission-checked facades:

| Accessor | Operations |
| --- | --- |
| `hb.records()` | `list`, `get`, `create`, `update`, `delete`, `undelete`, `search`, `list_links`, `create_link`, `delete_link` (through full Permissions v2 + Hooks + Proposals pipeline) |
| `hb.collections()` | `list`, `get`, `register`, `update`, `delete` |
| `hb.auth()` | `authenticate_headers`, `authenticate_token`, `actor_context`, `attenuate_token`, `revoke_principal_sessions`, `log_audit` |
| `hb.blobs()` | `get`, `list`, `delete` |
| `hb.automation()` | `workers`, `hooks`, `actions`, `invocations` CRUD & replay |
| `hb.events()` | `subscribe_changes`, `subscribe_schema_changes`, `subscribe_tools_changes`, `notify_tools_changed` |
| `hb.config()` | `origin`, `local_origin`, `has_capability`, `capabilities`, `workspace_dir` |

### 2.3 Extension Traits

- **`LocalBeforeHook`:** Synchronous async trait receiving `LocalHookContext { collection, event, record_id, actor, before, next, changed_fields }` and returning `Result<BeforeHookDecision>` (`Allow`, `Mutate`, `Reject`, `RequireProposal`). Runs alongside durable Pull Worker and Direct HTTP hooks in the CRUD write pipeline.
- **`LocalAfterChangeHook`:** Async observer receiving `RecordEvent { op, collection, record, actor }` after record commits (including approved proposals).
- **`LocalActionHandler` + `LocalActionSpec`:** Registers a typed in-process Custom Action (`collection`, `record`, or `global` scope) governed by Permissions v2 CEL (`allow_cel`, `require_proposal_cel`), automatically exposed on REST (`POST /v1/{coll}:{name}`, `POST /v1/{coll}/{id}:{name}`, `POST /v1/actions/{id}:invoke`), OpenAPI 3.1, and MCP `tools/list` / `tools/call`.
- **`McpExtension`:** Contributes additional MCP tools, resources, resource readers, and instructions to `/mcp` without modifying `homebase-server/src/mcp.rs`.

---

## 3. Decoupling Roadmap (Completed)

1. **PR 1 (`homebase-library-api`, #115):** Shipped `Homebase`, `HomebaseBuilder`, `HomebaseConfig`, `HomebaseHandle`, `McpExtension`, `LocalBeforeHook`, `LocalAfterChangeHook`, `LocalActionHandler`, and library embedding integration tests.
2. **PR 2 (`homestead-decouple-server`, #116):** Moved Homestead's `bundler`, `registry`, `sandboxes`, `surfaces`, `runtime`, app-origin page serving, runtime JS/CSS bundles, and MCP builder tools out of `homebase-server` into `crates/homestead-apps`, removing `features = ["apps"]` (`rquickjs`, `oxc`, `croner`) from `homebase-server`.
3. **PR 3 (`homestead-remove-edition`):** Eliminated `Edition` branching from `homebase-server` and `homestead-core`, configuring Homestead purely via `Homebase::builder(...)`, capabilities, and public extension hooks.

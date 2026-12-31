//! Public embeddable Rust library API for Homestead.
//!
//! Embedders construct a [`Homestead`] server via [`Homestead::builder`] and
//! interact exclusively through [`HomesteadHandle`] and the public extension
//! traits ([`LocalBeforeHook`], [`LocalAfterChangeHook`], [`LocalActionHandler`],
//! [`McpExtension`])—never touching private SQLite connections or internal `Hub` fields.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};

use axum::body::Bytes;
use axum::extract::Request;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::Router;
use homestead_core::policy::{eval_policy_condition, PolicyEvalContext};
use homestead_core::{
    Access, Action, ActionScope, ActorContext, BeforeHookDecision, Blob, Collection,
    CreateActionInput, CreateGroupInput, CreateHookInput, CreateProposalInput, CreateWorkerInput,
    CreatedWorker, Error, Hook, HookEvent, Invocation, IssueTokenOptions, IssuedToken,
    ListInvocationsParams, ListParams, ListResult, Principal, ProposalChange, Resource, Result,
    SearchHit, SignupMode, Store, UpdateActionInput, UpdateHookInput, UpdateWorkerInput, Worker,
};
use serde_json::{json, Value};

use crate::proposals::MutationOutcome;
use crate::{ops, Config, Hub};

/// Return value of a [`RequestInterceptor`]: either short-circuit with a response
/// or pass the request along to normal Homestead routing.
pub enum InterceptOutcome {
    Respond(Response),
    Continue(Box<Request>),
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type RouterFactory = Arc<dyn Fn(HomesteadHandle) -> Router + Send + Sync>;
pub type StartupFactory = Arc<dyn Fn(HomesteadHandle) -> BoxFuture<'static, ()> + Send + Sync>;
pub type SchemaObserverFn = Arc<dyn Fn(HomesteadHandle) + Send + Sync>;
pub type RequestInterceptor =
    Arc<dyn Fn(HomesteadHandle, Request) -> BoxFuture<'static, InterceptOutcome> + Send + Sync>;
pub type BlobAuthorizer = Arc<dyn Fn(&HomesteadHandle, &Principal, &str) -> bool + Send + Sync>;
pub type AppMethodHandler =
    Arc<dyn Fn(HomesteadHandle, Principal, String, String, Bytes) -> BoxFuture<'static, Option<crate::ApiResult>> + Send + Sync>;

// ── Public Hook, Action & MCP Extension Traits ──────────────────────────────

/// Context passed to an in-process synchronous [`LocalBeforeHook`].
#[derive(Debug, Clone)]
pub struct LocalHookContext {
    pub collection: String,
    pub event: HookEvent,
    pub record_id: Option<String>,
    pub actor: ActorContext,
    pub before: Option<Value>,
    pub next: Value,
    pub changed_fields: Vec<String>,
}

/// Synchronous in-process `before_create` / `before_update` / `before_delete` hook.
pub trait LocalBeforeHook: Send + Sync {
    fn handle<'a>(
        &'a self,
        hb: HomesteadHandle,
        ctx: LocalHookContext,
    ) -> BoxFuture<'a, Result<BeforeHookDecision>>;
}

/// Post-commit record change event delivered to [`LocalAfterChangeHook`].
#[derive(Debug, Clone)]
pub struct RecordEvent {
    pub op: &'static str,
    pub collection: String,
    pub record: Resource,
    pub actor: ActorContext,
    pub principal: Principal,
    pub trigger_depth: u8,
}

/// Asynchronous post-commit record change observer.
pub trait LocalAfterChangeHook: Send + Sync {
    fn on_record_change<'a>(
        &'a self,
        hb: HomesteadHandle,
        event: RecordEvent,
    ) -> BoxFuture<'a, ()>;
}

/// Declarative specification for an in-process Rust Custom Action.
#[derive(Debug, Clone)]
pub struct LocalActionSpec {
    pub id: String,
    pub name: String,
    pub scope: ActionScope,
    pub collection: Option<String>,
    pub display_name: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Value,
    pub allow_cel: String,
    pub require_proposal_cel: Option<String>,
    pub expose_mcp: bool,
}

impl LocalActionSpec {
    pub fn new(name: impl Into<String>, scope: ActionScope) -> Self {
        let name = name.into();
        Self {
            id: name.clone(),
            name,
            scope,
            collection: None,
            display_name: String::new(),
            description: String::new(),
            input_schema: json!({ "type": "object", "properties": {} }),
            output_schema: json!({ "type": "object" }),
            allow_cel: "actor.is_authenticated == true".into(),
            require_proposal_cel: None,
            expose_mcp: true,
        }
    }

    pub fn collection(mut self, coll: impl Into<String>) -> Self {
        let c = coll.into();
        if self.id == self.name {
            self.id = format!("{c}-{}", self.name);
        }
        self.collection = Some(c);
        self
    }

    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    pub fn description(mut self, desc: impl Into<String>) -> Self {
        self.description = desc.into();
        self
    }

    pub fn display_name(mut self, dn: impl Into<String>) -> Self {
        self.display_name = dn.into();
        self
    }

    pub fn input_schema(mut self, schema: Value) -> Self {
        self.input_schema = schema;
        self
    }

    pub fn output_schema(mut self, schema: Value) -> Self {
        self.output_schema = schema;
        self
    }

    pub fn allow_cel(mut self, cel: impl Into<String>) -> Self {
        self.allow_cel = cel.into();
        self
    }

    pub fn require_proposal_cel(mut self, cel: impl Into<String>) -> Self {
        self.require_proposal_cel = Some(cel.into());
        self
    }

    pub fn expose_mcp(mut self, expose: bool) -> Self {
        self.expose_mcp = expose;
        self
    }

    pub(crate) fn mcp_tool_name(&self) -> String {
        let sanitize = |raw: &str| -> String {
            raw.chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_lowercase()
                    } else {
                        '_'
                    }
                })
                .collect()
        };
        match (&self.scope, self.collection.as_deref()) {
            (ActionScope::Collection | ActionScope::Record, Some(coll)) => {
                format!("action_{}_{}", sanitize(coll), sanitize(&self.name))
            }
            _ => format!("action_{}", sanitize(&self.name)),
        }
    }

    pub(crate) fn mcp_input_schema(&self) -> Value {
        let mut schema = self.input_schema.clone();
        if !schema.is_object() {
            schema = json!({ "type": "object", "properties": {} });
        }
        if self.scope == ActionScope::Record {
            if let Some(obj) = schema.as_object_mut() {
                let props = obj
                    .entry("properties".to_string())
                    .or_insert_with(|| json!({}));
                if let Some(pmap) = props.as_object_mut() {
                    pmap.insert(
                        "record_id".into(),
                        json!({
                            "type": "string",
                            "description": format!(
                                "Target record ID in `{}`",
                                self.collection.as_deref().unwrap_or("collection")
                            )
                        }),
                    );
                }
                let req = obj
                    .entry("required".to_string())
                    .or_insert_with(|| json!([]));
                if let Some(arr) = req.as_array_mut() {
                    if !arr.iter().any(|v| v.as_str() == Some("record_id")) {
                        arr.insert(0, Value::String("record_id".into()));
                    }
                }
            }
        }
        schema
    }
}

/// Invocation context passed to an in-process [`LocalActionHandler`].
#[derive(Debug, Clone)]
pub struct LocalActionContext {
    pub action_id: String,
    pub action_name: String,
    pub scope: ActionScope,
    pub collection: Option<String>,
    pub record_id: Option<String>,
    pub record: Option<Value>,
    pub input: Value,
    pub actor: ActorContext,
    pub principal: Principal,
}

/// In-process Rust handler for a typed Custom Action.
pub trait LocalActionHandler: Send + Sync {
    fn invoke<'a>(
        &'a self,
        hb: HomesteadHandle,
        ctx: LocalActionContext,
    ) -> BoxFuture<'a, Result<Value>>;
}

/// Pluggable MCP extension contributing extra tools, resources, prompts, and instructions to `/mcp`.
pub trait McpExtension: Send + Sync {
    fn server_info_override(&self) -> Option<Value> {
        None
    }

    fn instructions_override(&self) -> Option<&str> {
        None
    }

    fn instructions_append(&self) -> Option<&str> {
        None
    }

    fn tools(&self, _hb: &HomesteadHandle, _who: &Principal) -> Vec<Value> {
        Vec::new()
    }

    fn call_tool<'a>(
        &'a self,
        _hb: &'a HomesteadHandle,
        _who: &'a Principal,
        _name: &'a str,
        _args: &'a Value,
    ) -> BoxFuture<'a, Option<Result<Value>>> {
        Box::pin(async { None })
    }

    fn resources(&self, _hb: &HomesteadHandle, _who: &Principal) -> Vec<Value> {
        Vec::new()
    }

    fn read_resource(
        &self,
        _hb: &HomesteadHandle,
        _who: &Principal,
        _uri: &str,
    ) -> Option<std::result::Result<(String, String), String>> {
        None
    }

    fn prompts(&self, _hb: &HomesteadHandle, _who: &Principal) -> Vec<Value> {
        Vec::new()
    }

    fn get_prompt(
        &self,
        _hb: &HomesteadHandle,
        _who: &Principal,
        _name: &str,
        _args: &Value,
    ) -> Option<Value> {
        None
    }
}

// ── Internal Extension Registry ─────────────────────────────────────────────

#[derive(Clone)]
pub(crate) struct RegisteredLocalBeforeHook {
    pub id: String,
    pub collection: String,
    pub event: HookEvent,
    pub handler: Arc<dyn LocalBeforeHook>,
}

#[derive(Clone)]
pub(crate) struct RegisteredLocalAction {
    pub spec: LocalActionSpec,
    pub handler: Arc<dyn LocalActionHandler>,
}

#[derive(Default)]
pub struct ExtensionRegistry {
    capabilities: RwLock<BTreeMap<String, bool>>,
    before_hooks: RwLock<Vec<RegisteredLocalBeforeHook>>,
    after_hooks: RwLock<Vec<Arc<dyn LocalAfterChangeHook>>>,
    local_actions: RwLock<Vec<RegisteredLocalAction>>,
    mcp_extensions: RwLock<Vec<Arc<dyn McpExtension>>>,
    schema_observers: RwLock<Vec<SchemaObserverFn>>,
    router_factories: Mutex<Vec<RouterFactory>>,
    request_interceptors: RwLock<Vec<RequestInterceptor>>,
    blob_authorizers: RwLock<Vec<BlobAuthorizer>>,
    app_method_handlers: RwLock<Vec<AppMethodHandler>>,
    host_fallback: Mutex<Option<RouterFactory>>,
    startup_hooks: Mutex<Vec<StartupFactory>>,
    states: RwLock<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

impl ExtensionRegistry {
    pub fn set_state<T: Send + Sync + 'static>(&self, state: Arc<T>) {
        self.states
            .write()
            .expect("extension states lock")
            .insert(TypeId::of::<T>(), state);
    }

    pub fn get_state<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.states
            .read()
            .expect("extension states lock")
            .get(&TypeId::of::<T>())
            .and_then(|s| Arc::clone(s).downcast::<T>().ok())
    }

    pub fn set_capability(&self, key: impl Into<String>, value: bool) {
        self.capabilities
            .write()
            .expect("capabilities lock")
            .insert(key.into(), value);
    }

    pub fn capabilities_snapshot(&self) -> BTreeMap<String, bool> {
        self.capabilities
            .read()
            .expect("capabilities lock")
            .clone()
    }

    pub fn has_capability(&self, key: &str) -> bool {
        self.capabilities
            .read()
            .expect("capabilities lock")
            .get(key)
            .copied()
            .unwrap_or(false)
    }

    pub(crate) fn add_before_hook(&self, hook: RegisteredLocalBeforeHook) {
        self.before_hooks
            .write()
            .expect("before_hooks lock")
            .push(hook);
    }

    pub(crate) fn matching_before_hooks(
        &self,
        collection: &str,
        event: HookEvent,
    ) -> Vec<RegisteredLocalBeforeHook> {
        self.before_hooks
            .read()
            .expect("before_hooks lock")
            .iter()
            .filter(|h| h.event == event && (h.collection == collection || h.collection == "*"))
            .cloned()
            .collect()
    }

    pub fn add_after_hook(&self, hook: Arc<dyn LocalAfterChangeHook>) {
        self.after_hooks
            .write()
            .expect("after_hooks lock")
            .push(hook);
    }

    pub(crate) fn fire_after_change(&self, hub: &Hub, event: RecordEvent) {
        let hooks = self
            .after_hooks
            .read()
            .expect("after_hooks lock")
            .clone();
        if hooks.is_empty() {
            return;
        }
        let Some(shared) = hub.shared_arc() else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let handle = HomesteadHandle { hub: shared };
        for hook in hooks {
            let hb = handle.clone();
            let ev = event.clone();
            tokio::spawn(async move {
                hook.on_record_change(hb, ev).await;
            });
        }
    }

    pub(crate) fn add_local_action(&self, action: RegisteredLocalAction) {
        self.local_actions
            .write()
            .expect("local_actions lock")
            .push(action);
    }

    pub(crate) fn local_actions_snapshot(&self) -> Vec<RegisteredLocalAction> {
        self.local_actions
            .read()
            .expect("local_actions lock")
            .clone()
    }

    pub(crate) fn find_local_action(
        &self,
        scope: ActionScope,
        collection: Option<&str>,
        name: &str,
    ) -> Option<RegisteredLocalAction> {
        self.local_actions
            .read()
            .expect("local_actions lock")
            .iter()
            .find(|a| {
                a.spec.scope == scope
                    && a.spec.collection.as_deref() == collection
                    && a.spec.name == name
            })
            .cloned()
    }

    pub(crate) fn find_local_action_by_id(&self, id: &str) -> Option<RegisteredLocalAction> {
        let clean = id.trim().strip_prefix("actions/").unwrap_or(id.trim());
        self.local_actions
            .read()
            .expect("local_actions lock")
            .iter()
            .find(|a| a.spec.id == clean)
            .cloned()
    }

    pub(crate) fn find_local_action_by_mcp_tool(
        &self,
        tool_name: &str,
    ) -> Option<RegisteredLocalAction> {
        self.local_actions
            .read()
            .expect("local_actions lock")
            .iter()
            .find(|a| a.spec.expose_mcp && a.spec.mcp_tool_name() == tool_name)
            .cloned()
    }

    pub fn add_mcp_extension(&self, ext: Arc<dyn McpExtension>) {
        self.mcp_extensions
            .write()
            .expect("mcp_extensions lock")
            .push(ext);
    }

    pub(crate) fn mcp_extensions_snapshot(&self) -> Vec<Arc<dyn McpExtension>> {
        self.mcp_extensions
            .read()
            .expect("mcp_extensions lock")
            .clone()
    }

    pub fn add_schema_observer(&self, cb: SchemaObserverFn) {
        self.schema_observers
            .write()
            .expect("schema_observers lock")
            .push(cb);
    }

    pub(crate) fn notify_schema_observers(&self, hub: &Hub) {
        let obs = self
            .schema_observers
            .read()
            .expect("schema_observers lock")
            .clone();
        if obs.is_empty() {
            return;
        }
        if let Some(shared) = hub.shared_arc() {
            let hb = HomesteadHandle { hub: shared };
            for cb in obs {
                cb(hb.clone());
            }
        }
    }

    pub fn add_router_factory(&self, f: RouterFactory) {
        self.router_factories
            .lock()
            .expect("router_factories lock")
            .push(f);
    }

    pub(crate) fn take_router_factories(&self) -> Vec<RouterFactory> {
        self.router_factories
            .lock()
            .expect("router_factories lock")
            .clone()
    }

    pub fn add_request_interceptor(&self, f: RequestInterceptor) {
        self.request_interceptors
            .write()
            .expect("request_interceptors lock")
            .push(f);
    }

    pub(crate) fn request_interceptors_snapshot(&self) -> Vec<RequestInterceptor> {
        self.request_interceptors
            .read()
            .expect("request_interceptors lock")
            .clone()
    }

    pub fn add_blob_authorizer(&self, f: BlobAuthorizer) {
        self.blob_authorizers
            .write()
            .expect("blob_authorizers lock")
            .push(f);
    }

    pub(crate) fn blob_allows_read(&self, hub: &Hub, who: &Principal, blob_path: &str) -> bool {
        let auths = self
            .blob_authorizers
            .read()
            .expect("blob_authorizers lock")
            .clone();
        if auths.is_empty() {
            return false;
        }
        let Some(shared) = hub.shared_arc() else {
            return false;
        };
        let hb = HomesteadHandle { hub: shared };
        auths.iter().any(|f| f(&hb, who, blob_path))
    }

    pub fn add_app_method_handler(&self, f: AppMethodHandler) {
        self.app_method_handlers
            .write()
            .expect("app_method_handlers lock")
            .push(f);
    }

    pub(crate) async fn dispatch_app_method(
        &self,
        hub: &Arc<Hub>,
        who: &Principal,
        app_id: &str,
        method: &str,
        body: &Bytes,
    ) -> Option<crate::ApiResult> {
        let handlers = self
            .app_method_handlers
            .read()
            .expect("app_method_handlers lock")
            .clone();
        if handlers.is_empty() {
            return None;
        }
        let hb = HomesteadHandle {
            hub: Arc::clone(hub),
        };
        for h in handlers {
            if let Some(res) = h(
                hb.clone(),
                who.clone(),
                app_id.to_string(),
                method.to_string(),
                body.clone(),
            )
            .await
            {
                return Some(res);
            }
        }
        None
    }

    pub fn set_host_fallback(&self, f: RouterFactory) {
        *self.host_fallback.lock().expect("host_fallback lock") = Some(f);
    }

    pub(crate) fn host_fallback(&self) -> Option<RouterFactory> {
        self.host_fallback
            .lock()
            .expect("host_fallback lock")
            .clone()
    }

    pub fn add_startup_hook(&self, f: StartupFactory) {
        self.startup_hooks
            .lock()
            .expect("startup_hooks lock")
            .push(f);
    }

    pub(crate) fn take_startup_hooks(&self) -> Vec<StartupFactory> {
        std::mem::take(&mut *self.startup_hooks.lock().expect("startup_hooks lock"))
    }
}

/// Evaluates Permissions v2 CEL and invokes an in-process [`RegisteredLocalAction`].
pub(crate) async fn invoke_local_action(
    hub: &Arc<Hub>,
    who: &Principal,
    actor: &ActorContext,
    registered: &RegisteredLocalAction,
    record_id: Option<&str>,
    input: Value,
) -> Result<MutationOutcome<Value>> {
    let spec = &registered.spec;
    crate::actions_api::validate_action_input(&spec.input_schema, &input)?;

    let record_snap: Option<Value> = match spec.scope {
        ActionScope::Record => {
            let coll = spec.collection.as_deref().ok_or_else(|| {
                Error::Internal(format!(
                    "actions/{} missing collection for record scope",
                    spec.id
                ))
            })?;
            let rid = record_id
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| Error::invalid("record_id is required for record action"))?;
            let full_path = if rid.contains('/') {
                rid.to_string()
            } else {
                format!("{coll}/{rid}")
            };
            let rec = ops::visible_by_path(hub, who, &full_path, Access::Read)?;
            if rec.collection != coll {
                return Err(Error::invalid(format!(
                    "record \"{full_path}\" does not belong to collection \"{coll}\""
                )));
            }
            Some(rec.to_json())
        }
        ActionScope::Collection | ActionScope::Global => None,
    };

    let needs_proposal = {
        let eval_ctx = PolicyEvalContext {
            actor,
            record: record_snap.as_ref(),
            next: None,
            input: Some(&input),
            changed_fields: &[],
            ref_resolver: None,
            grant_checker: None,
        };
        if !actor.is_superuser
            && !eval_policy_condition(&spec.allow_cel, &eval_ctx).unwrap_or(false)
        {
            return Err(Error::PermissionDenied(format!(
                "{} is not allowed to invoke actions/{}",
                who.path(),
                spec.id
            )));
        }
        spec.require_proposal_cel
            .as_deref()
            .filter(|cel| eval_policy_condition(cel, &eval_ctx).unwrap_or(false))
            .map(str::to_string)
    };

    if let Some(req_cel) = needs_proposal {
        let (_, op) = hub.store.create_proposal(
            who,
            actor,
            CreateProposalInput {
                title: if spec.display_name.is_empty() {
                    format!("Invoke actions/{}", spec.id)
                } else {
                    spec.display_name.clone()
                },
                reason: String::new(),
                policy_reason: format!(
                    "action actions/{} requires approval ({req_cel})",
                    spec.id
                ),
                derived_from: Vec::new(),
                changes: vec![ProposalChange::ActionInvoke {
                    action_id: spec.id.clone(),
                    collection: spec.collection.clone(),
                    record_id: record_id.map(str::to_string),
                    input,
                }],
                approvers: Vec::new(),
                unwrap_single: true,
            },
        )?;
        return Ok(MutationOutcome::Pending(op));
    }

    let ctx = LocalActionContext {
        action_id: spec.id.clone(),
        action_name: spec.name.clone(),
        scope: spec.scope,
        collection: spec.collection.clone(),
        record_id: record_id.map(str::to_string),
        record: record_snap,
        input,
        actor: actor.clone(),
        principal: who.clone(),
    };
    let hb = HomesteadHandle {
        hub: Arc::clone(hub),
    };
    let out = registered.handler.invoke(hb, ctx).await?;
    Ok(MutationOutcome::Immediate(out))
}

// ── Public Configuration & Builder ──────────────────────────────────────────

enum DbSource {
    File(PathBuf),
    InMemory,
}

/// Configuration for building an embedded [`Homestead`] instance.
pub struct HomesteadConfig {
    db: DbSource,
    origin: String,
    workspace_dir: Option<PathBuf>,
    setup_code: Option<String>,
    local_key: Option<String>,
    sandbox: Option<String>,
    allow_local_hook_urls: Option<bool>,
    db_backend: Option<Arc<dyn homestead_core::DbBackend>>,
    blob_backend: Option<Arc<dyn homestead_core::BlobBackend>>,
    cors_origins: Vec<String>,
}

impl HomesteadConfig {
    /// Opens (or creates) a SQLite-backed Homestead instance at `db_path`.
    pub fn open(db_path: impl Into<PathBuf>, origin: impl Into<String>) -> Self {
        Self {
            db: DbSource::File(db_path.into()),
            origin: origin.into(),
            workspace_dir: None,
            setup_code: None,
            local_key: None,
            sandbox: None,
            allow_local_hook_urls: None,
            db_backend: None,
            blob_backend: None,
            cors_origins: Vec::new(),
        }
    }

    /// Creates an ephemeral in-memory Homestead instance (ideal for tests and preview sandboxes).
    pub fn in_memory(origin: impl Into<String>) -> Self {
        Self {
            db: DbSource::InMemory,
            origin: origin.into(),
            workspace_dir: None,
            setup_code: None,
            local_key: None,
            sandbox: None,
            allow_local_hook_urls: Some(true),
            db_backend: None,
            blob_backend: None,
            cors_origins: Vec::new(),
        }
    }

    pub fn with_workspace_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.workspace_dir = Some(dir.into());
        self
    }

    pub fn with_setup_code(mut self, code: impl Into<String>) -> Self {
        self.setup_code = Some(code.into());
        self
    }

    pub fn with_local_key(mut self, key: impl Into<String>) -> Self {
        self.local_key = Some(key.into());
        self
    }

    pub fn with_sandbox(mut self, sandbox_id: impl Into<String>) -> Self {
        self.sandbox = Some(sandbox_id.into());
        self
    }

    pub fn with_allow_local_hook_urls(mut self, allow: bool) -> Self {
        self.allow_local_hook_urls = Some(allow);
        self
    }

    /// Configures a custom [`homestead_core::DbBackend`] (such as Turso / libSQL).
    pub fn with_db_backend(mut self, backend: Arc<dyn homestead_core::DbBackend>) -> Self {
        self.db_backend = Some(backend);
        self
    }

    /// Configures a custom [`homestead_core::BlobBackend`] (such as S3 / Cloudflare R2).
    pub fn with_blob_backend(mut self, backend: Arc<dyn homestead_core::BlobBackend>) -> Self {
        self.blob_backend = Some(backend);
        self
    }

    /// Configures explicit Bearer-only CORS origins (e.g. for split frontend/backend SPAs).
    pub fn with_cors_origins<I, S>(mut self, origins: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.cors_origins = origins.into_iter().map(Into::into).collect();
        self
    }
}

/// Fluent builder for assembling and extending a [`Homestead`] server as a Rust library.
pub struct HomesteadBuilder {
    config: HomesteadConfig,
    default_signup_mode: Option<SignupMode>,
    collection_presets: Vec<Collection>,
    group_presets: Vec<CreateGroupInput>,
    capabilities: BTreeMap<String, bool>,
    before_hooks: Vec<RegisteredLocalBeforeHook>,
    after_hooks: Vec<Arc<dyn LocalAfterChangeHook>>,
    local_actions: Vec<RegisteredLocalAction>,
    mcp_extensions: Vec<Arc<dyn McpExtension>>,
    schema_observers: Vec<SchemaObserverFn>,
    router_factories: Vec<RouterFactory>,
    request_interceptors: Vec<RequestInterceptor>,
    blob_authorizers: Vec<BlobAuthorizer>,
    app_method_handlers: Vec<AppMethodHandler>,
    host_fallback: Option<RouterFactory>,
    startup_hooks: Vec<StartupFactory>,
    public_site: Option<crate::StaticSiteConfig>,
    blueprint_sites: Vec<(String, crate::StaticSiteConfig)>,
}

impl HomesteadBuilder {
    pub fn with_default_signup_mode(mut self, mode: SignupMode) -> Self {
        self.default_signup_mode = Some(mode);
        self
    }

    /// Idempotently registers a collection on startup if it does not already exist.
    pub fn with_collection_preset(mut self, spec: Collection) -> Self {
        self.collection_presets.push(spec);
        self
    }

    /// Idempotently creates a Permissions v2 subject group on startup if it does not already exist.
    pub fn with_group_preset(
        mut self,
        id: impl Into<String>,
        display_name: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        self.group_presets.push(CreateGroupInput {
            id: id.into(),
            display_name: display_name.into(),
            description: description.into(),
        });
        self
    }

    /// Advertises a boolean feature flag under `GET /v1/capabilities`.
    pub fn with_capability(mut self, name: impl Into<String>, enabled: bool) -> Self {
        self.capabilities.insert(name.into(), enabled);
        self
    }

    /// Registers an in-process synchronous `before_*` hook on `collection` (or `"*"`).
    pub fn on_before_hook(
        mut self,
        id: impl Into<String>,
        collection: impl Into<String>,
        event: HookEvent,
        handler: Arc<dyn LocalBeforeHook>,
    ) -> Self {
        self.before_hooks.push(RegisteredLocalBeforeHook {
            id: id.into(),
            collection: collection.into(),
            event,
            handler,
        });
        self
    }

    /// Registers an in-process async observer invoked after record commits.
    pub fn on_after_change(mut self, handler: Arc<dyn LocalAfterChangeHook>) -> Self {
        self.after_hooks.push(handler);
        self
    }

    /// Registers an in-process typed Custom Action exposed via REST, OpenAPI 3.1, and MCP.
    pub fn with_local_action(
        mut self,
        spec: LocalActionSpec,
        handler: Arc<dyn LocalActionHandler>,
    ) -> Self {
        self.local_actions
            .push(RegisteredLocalAction { spec, handler });
        self
    }

    /// Mounts additional Axum routes alongside Homestead's AEP routes.
    pub fn with_router<F>(mut self, factory: F) -> Self
    where
        F: Fn(HomesteadHandle) -> Router + Send + Sync + 'static,
    {
        self.router_factories.push(Arc::new(factory));
        self
    }

    /// Registers a fallback router (e.g. for custom subdomain or SPA host routing).
    pub fn with_host_fallback<F>(mut self, factory: F) -> Self
    where
        F: Fn(HomesteadHandle) -> Router + Send + Sync + 'static,
    {
        self.host_fallback = Some(Arc::new(factory));
        self
    }

    /// Registers a pre-routing request interceptor (e.g. for custom subdomain or preview host routing).
    pub fn with_request_interceptor(mut self, interceptor: RequestInterceptor) -> Self {
        self.request_interceptors.push(interceptor);
        self
    }

    /// Registers an additional blob read authorizer (e.g. for published guest surfaces).
    pub fn with_blob_authorizer(mut self, authorizer: BlobAuthorizer) -> Self {
        self.blob_authorizers.push(authorizer);
        self
    }

    /// Registers a custom `POST /v1/apps/{id}:{method}` extension handler.
    pub fn with_app_method_handler(mut self, handler: AppMethodHandler) -> Self {
        self.app_method_handlers.push(handler);
        self
    }

    /// Registers an [`McpExtension`] contributing additional tools and resources to `/mcp`.
    pub fn with_mcp_extension(mut self, ext: Arc<dyn McpExtension>) -> Self {
        self.mcp_extensions.push(ext);
        self
    }

    /// Registers a callback invoked whenever dynamic collection schemas change.
    pub fn on_schema_change<F>(mut self, cb: F) -> Self
    where
        F: Fn(HomesteadHandle) + Send + Sync + 'static,
    {
        self.schema_observers.push(Arc::new(cb));
        self
    }

    /// Registers an async background task started when the server router is initialized.
    pub fn on_start<F, Fut>(mut self, cb: F) -> Self
    where
        F: Fn(HomesteadHandle) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.startup_hooks
            .push(Arc::new(move |hb| Box::pin(cb(hb))));
        self
    }

    /// Mounts a root static frontend directory (`/` with optional SPA fallback), placing
    /// the embedded Admin Console at `/_/`.
    pub fn with_public_dir(mut self, dir: impl Into<PathBuf>, spa_fallback: bool) -> Self {
        self.public_site = Some(crate::StaticSiteConfig::new(dir).with_spa_fallback(spa_fallback));
        self
    }

    /// Mounts an isolated Blueprint static frontend (`{blueprint_id}.apps.<host>` and sandboxed `/apps/{blueprint_id}/`).
    pub fn with_blueprint_site(
        mut self,
        blueprint_id: impl Into<String>,
        site: crate::StaticSiteConfig,
    ) -> Self {
        self.blueprint_sites.push((blueprint_id.into(), site));
        self
    }

    /// Constructs the [`Homestead`] instance, applying all presets and wiring extensions.
    pub fn build(self) -> std::result::Result<Homestead, String> {
        let store = match (
            self.config.db_backend.clone(),
            &self.config.db,
            self.config.blob_backend.clone(),
        ) {
            (Some(db_backend), DbSource::File(p), blob_opt) => {
                let mut dir = p.as_os_str().to_owned();
                dir.push(".files");
                let blob_dir = PathBuf::from(dir);
                let blob_backend = match blob_opt {
                    Some(b) => b,
                    None => Arc::new(
                        homestead_core::LocalFsBlobBackend::new(blob_dir.clone())
                            .map_err(|e| format!("could not initialize blob dir: {e}"))?,
                    ),
                };
                let ai_secret = db_backend.local_sqlite_path().map(|lp| {
                    let mut s = lp.as_os_str().to_owned();
                    s.push(".ai-secrets");
                    PathBuf::from(s)
                });
                Store::open_with_db_and_blobs(db_backend, blob_dir, blob_backend, ai_secret)
            }
            (Some(db_backend), DbSource::InMemory, blob_opt) => {
                let id = homestead_core::ids::random(12);
                let blob_dir = std::env::temp_dir().join(format!("homestead-{id}"));
                let blob_backend = match blob_opt {
                    Some(b) => b,
                    None => Arc::new(
                        homestead_core::LocalFsBlobBackend::new(blob_dir.clone())
                            .map_err(|e| format!("could not initialize blob dir: {e}"))?,
                    ),
                };
                Store::open_with_db_and_blobs(db_backend, blob_dir, blob_backend, None)
            }
            (None, DbSource::InMemory, None) => Store::open_in_memory(),
            (None, DbSource::InMemory, Some(b)) => Store::open_in_memory_with_blob_backend(b),
            (None, DbSource::File(p), None) => Store::open(p),
            (None, DbSource::File(p), Some(b)) => Store::open_with_blob_backend(p, b),
        }
        .map_err(|e| format!("could not open Homestead store: {e}"))?;

        if let Some(mode) = self.default_signup_mode {
            store
                .ensure_default_signup_mode(mode)
                .map_err(|e| format!("failed to set default signup mode: {e}"))?;
        }
        for spec in &self.collection_presets {
            if store.collection(&spec.name).is_err() {
                store
                    .register_collection(spec, "preset")
                    .map_err(|e| format!("failed to register preset collection {}: {e}", spec.name))?;
            }
        }
        for grp in &self.group_presets {
            if store.get_group(&grp.id).is_err() {
                store
                    .create_group(grp.clone())
                    .map_err(|e| format!("failed to register preset group {}: {e}", grp.id))?;
            }
        }

        let hub = Hub::new(
            store,
            Config {
                origin: self.config.origin,
                setup_code: self.config.setup_code,
                sandbox: self.config.sandbox,
                local_key: self.config.local_key,
            },
        )?;
        if let Some(allow) = self.config.allow_local_hook_urls {
            hub.hooks.set_allow_local_http_urls(allow);
        }
        if !self.config.cors_origins.is_empty() {
            hub.set_cors_origins(self.config.cors_origins)?;
        }
        if let Some(site) = self.public_site {
            hub.set_public_site(Some(site));
        }
        for (id, site) in self.blueprint_sites {
            hub.set_blueprint_site(id, site);
        }

        for (k, v) in self.capabilities {
            hub.extensions.set_capability(k, v);
        }
        for h in self.before_hooks {
            hub.extensions.add_before_hook(h);
        }
        for h in self.after_hooks {
            hub.extensions.add_after_hook(h);
        }
        for a in self.local_actions {
            hub.extensions.add_local_action(a);
        }
        for ext in self.mcp_extensions {
            hub.extensions.add_mcp_extension(ext);
        }
        for obs in self.schema_observers {
            hub.extensions.add_schema_observer(obs);
        }
        for rf in self.router_factories {
            hub.extensions.add_router_factory(rf);
        }
        for ri in self.request_interceptors {
            hub.extensions.add_request_interceptor(ri);
        }
        for ba in self.blob_authorizers {
            hub.extensions.add_blob_authorizer(ba);
        }
        for am in self.app_method_handlers {
            hub.extensions.add_app_method_handler(am);
        }
        if let Some(hf) = self.host_fallback {
            hub.extensions.set_host_fallback(hf);
        }
        for sh in self.startup_hooks {
            hub.extensions.add_startup_hook(sh);
        }

        let shared = Arc::new(hub);
        shared.set_shared();
        Ok(Homestead { hub: shared })
    }
}

/// An assembled embeddable Homestead server instance.
pub struct Homestead {
    hub: Arc<Hub>,
}

impl Homestead {
    /// Starts building a configured Homestead server instance.
    pub fn builder(config: HomesteadConfig) -> HomesteadBuilder {
        HomesteadBuilder {
            config,
            default_signup_mode: None,
            collection_presets: Vec::new(),
            group_presets: Vec::new(),
            capabilities: BTreeMap::new(),
            before_hooks: Vec::new(),
            after_hooks: Vec::new(),
            local_actions: Vec::new(),
            mcp_extensions: Vec::new(),
            schema_observers: Vec::new(),
            router_factories: Vec::new(),
            request_interceptors: Vec::new(),
            blob_authorizers: Vec::new(),
            app_method_handlers: Vec::new(),
            host_fallback: None,
            startup_hooks: Vec::new(),
            public_site: None,
            blueprint_sites: Vec::new(),
        }
    }

    /// Returns a cloneable public [`HomesteadHandle`] for interacting with data, auth, and events.
    pub fn handle(&self) -> HomesteadHandle {
        HomesteadHandle {
            hub: Arc::clone(&self.hub),
        }
    }

    /// Builds the full Axum [`Router`] (including all registered extension routes and background tasks).
    pub fn router(&self) -> Router {
        crate::router_shared(Arc::clone(&self.hub))
    }

    /// Serves Homestead on `listener` until shutdown.
    pub async fn serve(&self, listener: tokio::net::TcpListener) -> std::result::Result<(), String> {
        self.serve_with_graceful_shutdown(listener, async {
            let _ = crate::serve::shutdown_signal().await;
        })
        .await
    }

    /// Serves Homestead on `listener` until `signal` resolves, then drains in-flight requests
    /// and flushes SQLite state cleanly.
    pub async fn serve_with_graceful_shutdown<F>(
        &self,
        listener: tokio::net::TcpListener,
        signal: F,
    ) -> std::result::Result<(), String>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let addr = listener
            .local_addr()
            .map_err(|e| format!("could not read listener address: {e}"))?;
        let local = format!("http://localhost:{}", addr.port());
        self.hub.set_local_origin(&local);
        let app = self.router();
        let serve_res = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(signal)
        .await
        .map_err(|e| format!("server error: {e}"));
        let hub = Arc::clone(&self.hub);
        if let Ok(Err(e)) =
            tokio::task::spawn_blocking(move || hub.store.flush_on_shutdown()).await
        {
            eprintln!("shutdown database flush warning: {e}");
        }
        serve_res
    }
}

// ── Public HomesteadHandle & Sub-Facades ─────────────────────────────────────

/// Public, permission-checked handle to a running Homestead instance.
#[derive(Clone)]
pub struct HomesteadHandle {
    pub(crate) hub: Arc<Hub>,
}

impl HomesteadHandle {
    #[doc(hidden)]
    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    /// Record CRUD, search, and links (through Permissions v2 + Hooks + Proposals).
    pub fn records(&self) -> RecordsApi<'_> {
        RecordsApi { hub: &self.hub }
    }

    /// Dynamic collection schema management.
    pub fn collections(&self) -> CollectionsApi<'_> {
        CollectionsApi { hub: &self.hub }
    }

    /// Authentication, actor resolution, and token attenuation.
    pub fn auth(&self) -> AuthApi<'_> {
        AuthApi { hub: &self.hub }
    }

    /// File blob metadata and deletion.
    pub fn blobs(&self) -> BlobsApi<'_> {
        BlobsApi { hub: &self.hub }
    }

    /// Durable workers, hooks, actions, and invocations management.
    pub fn automation(&self) -> AutomationApi<'_> {
        AutomationApi { hub: &self.hub }
    }

    /// Real-time watch bus subscriptions.
    pub fn events(&self) -> EventsApi<'_> {
        EventsApi { hub: &self.hub }
    }

    /// Server origin, workspace paths, and capabilities.
    pub fn config(&self) -> ConfigApi<'_> {
        ConfigApi { hub: &self.hub }
    }
}

pub struct RecordsApi<'a> {
    hub: &'a Hub,
}

impl<'a> RecordsApi<'a> {
    pub fn list(&self, who: &Principal, collection: &str, params: ListParams) -> Result<ListResult> {
        ops::list(self.hub, who, collection, params)
    }

    pub fn get(&self, who: &Principal, collection: &str, id: &str) -> Result<Resource> {
        ops::visible(self.hub, who, collection, id, Access::Read)
    }

    pub fn get_by_path(&self, who: &Principal, path: &str) -> Result<Resource> {
        ops::visible_by_path(self.hub, who, path, Access::Read)
    }

    pub async fn create(
        &self,
        who: &Principal,
        collection: &str,
        id: Option<&str>,
        body: Value,
    ) -> Result<MutationOutcome<Resource>> {
        ops::create_or_propose(self.hub, who, None, collection, id, body).await
    }

    pub async fn create_in_parent(
        &self,
        who: &Principal,
        collection: &str,
        parent: &str,
        id: Option<&str>,
        body: Value,
    ) -> Result<MutationOutcome<Resource>> {
        ops::create_in_parent_or_propose(self.hub, who, None, collection, parent, id, body).await
    }

    pub async fn update(
        &self,
        who: &Principal,
        collection: &str,
        id: &str,
        patch: Value,
        if_match: Option<&str>,
    ) -> Result<MutationOutcome<Resource>> {
        ops::update_or_propose(self.hub, who, None, collection, id, patch, if_match).await
    }

    pub async fn update_by_path(
        &self,
        who: &Principal,
        path: &str,
        patch: Value,
        if_match: Option<&str>,
    ) -> Result<MutationOutcome<Resource>> {
        ops::update_by_path_or_propose(self.hub, who, None, path, patch, if_match).await
    }

    pub async fn delete(
        &self,
        who: &Principal,
        collection: &str,
        id: &str,
        if_match: Option<&str>,
    ) -> Result<MutationOutcome<Resource>> {
        ops::delete_or_propose(self.hub, who, None, collection, id, if_match).await
    }

    pub async fn delete_by_path(
        &self,
        who: &Principal,
        path: &str,
        if_match: Option<&str>,
        force: bool,
    ) -> Result<MutationOutcome<Resource>> {
        ops::delete_by_path_or_propose(self.hub, who, None, path, if_match, force).await
    }

    pub fn undelete(
        &self,
        who: &Principal,
        collection: &str,
        id: &str,
        if_match: Option<&str>,
    ) -> Result<MutationOutcome<Resource>> {
        ops::undelete_or_propose(self.hub, who, None, collection, id, if_match)
    }

    pub fn undelete_by_path(
        &self,
        who: &Principal,
        path: &str,
        if_match: Option<&str>,
    ) -> Result<MutationOutcome<Resource>> {
        ops::undelete_by_path_or_propose(self.hub, who, None, path, if_match)
    }

    pub fn search(
        &self,
        who: &Principal,
        query: &str,
        collections: Option<&[String]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.hub.store.search(who, query, collections, limit)
    }
}

pub struct CollectionsApi<'a> {
    hub: &'a Hub,
}

impl<'a> CollectionsApi<'a> {
    pub fn list(&self) -> Result<Vec<Collection>> {
        self.hub.collections()
    }

    pub fn get(&self, name: &str) -> Result<Collection> {
        self.hub.store.collection(name)
    }

    pub fn register(&self, spec: &Collection, actor: &str) -> Result<Collection> {
        self.hub.store.register_collection(spec, actor)
    }

    pub fn update(&self, spec: &Collection, actor: &str) -> Result<Collection> {
        self.hub.store.update_collection(spec, actor)
    }

    pub fn delete(&self, name: &str) -> Result<()> {
        self.hub.store.delete_collection(name)
    }
}

pub struct AuthApi<'a> {
    hub: &'a Hub,
}

impl<'a> AuthApi<'a> {
    pub fn authenticate_headers(&self, headers: &HeaderMap) -> Result<Principal> {
        crate::auth::require(self.hub, headers).map_err(|e| e.0)
    }

    pub fn authenticate_token(&self, token: &str) -> Result<Principal> {
        self.hub.store.authenticate(token)
    }

    pub fn actor_context(&self, who: &Principal) -> Result<ActorContext> {
        self.hub.store.actor_context(who)
    }

    pub fn attenuate_token(
        &self,
        caller_token: &str,
        who: &Principal,
        opts: IssueTokenOptions,
    ) -> Result<IssuedToken> {
        self.hub.store.attenuate_token(caller_token, who, opts)
    }

    pub fn revoke_principal_sessions(&self, principal: &str, actor: &str) -> Result<usize> {
        self.hub.store.revoke_principal_sessions(principal, actor)
    }

    pub fn log_audit(&self, actor: &str, action: &str, target: &str) -> Result<()> {
        self.hub.store.log_auth(actor, action, target)
    }
}

pub struct BlobsApi<'a> {
    hub: &'a Hub,
}

impl<'a> BlobsApi<'a> {
    pub fn get(&self, id: &str) -> Result<Blob> {
        self.hub.store.blob(id)
    }

    pub fn list(&self, owners: Option<&[String]>, limit: i64) -> Result<Vec<Blob>> {
        self.hub.store.blobs(owners, limit)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        self.hub.store.delete_blob(id)
    }
}

pub struct AutomationApi<'a> {
    hub: &'a Hub,
}

impl<'a> AutomationApi<'a> {
    pub fn create_worker(&self, input: CreateWorkerInput) -> Result<CreatedWorker> {
        self.hub.store.create_worker(input)
    }
    pub fn list_workers(&self) -> Result<Vec<Worker>> {
        self.hub.store.list_workers()
    }
    pub fn update_worker(&self, id: &str, patch: UpdateWorkerInput) -> Result<Worker> {
        self.hub.store.update_worker(id, patch)
    }
    pub fn delete_worker(&self, id: &str) -> Result<()> {
        self.hub.store.delete_worker(id)
    }
    pub fn create_hook(&self, input: CreateHookInput) -> Result<Hook> {
        self.hub.store.create_hook(input)
    }
    pub fn list_hooks(&self, collection: Option<&str>, event: Option<HookEvent>) -> Result<Vec<Hook>> {
        self.hub.store.list_hooks(collection, event)
    }
    pub fn update_hook(&self, id: &str, patch: UpdateHookInput) -> Result<Hook> {
        self.hub.store.update_hook(id, patch)
    }
    pub fn delete_hook(&self, id: &str) -> Result<()> {
        self.hub.store.delete_hook(id)
    }
    pub fn create_action(&self, input: CreateActionInput) -> Result<Action> {
        let a = self.hub.store.create_action(input)?;
        self.hub.notify_tools_changed();
        Ok(a)
    }
    pub fn list_actions(&self, collection: Option<&str>) -> Result<Vec<Action>> {
        self.hub.store.list_actions(collection)
    }
    pub fn update_action(&self, id: &str, patch: UpdateActionInput) -> Result<Action> {
        let a = self.hub.store.update_action(id, patch)?;
        self.hub.notify_tools_changed();
        Ok(a)
    }
    pub fn delete_action(&self, id: &str) -> Result<()> {
        self.hub.store.delete_action(id)?;
        self.hub.notify_tools_changed();
        Ok(())
    }
    pub fn list_invocations(&self, params: ListInvocationsParams) -> Result<Vec<Invocation>> {
        self.hub.store.list_invocations(params)
    }
    pub fn replay_invocation(&self, id: &str) -> Result<Invocation> {
        self.hub.store.replay_invocation(id)
    }
}

pub struct EventsApi<'a> {
    hub: &'a Hub,
}

impl<'a> EventsApi<'a> {
    pub fn subscribe_changes(&self) -> tokio::sync::watch::Receiver<i64> {
        self.hub.subscribe_changes()
    }

    pub fn subscribe_schema_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.hub.subscribe_schema_changes()
    }

    pub fn subscribe_tools_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.hub.subscribe_tools_changes()
    }

    pub fn notify_tools_changed(&self) {
        self.hub.notify_tools_changed();
    }
}

pub struct ConfigApi<'a> {
    hub: &'a Hub,
}

impl<'a> ConfigApi<'a> {
    pub fn origin(&self) -> String {
        self.hub.origin()
    }

    pub fn local_origin(&self) -> String {
        self.hub.local_origin()
    }

    pub fn has_capability(&self, name: &str) -> bool {
        self.hub.extensions.has_capability(name)
    }

    pub fn capabilities(&self) -> BTreeMap<String, bool> {
        self.hub.extensions.capabilities_snapshot()
    }
}

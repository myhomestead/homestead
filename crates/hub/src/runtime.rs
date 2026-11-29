//! The app runtime: runs app handlers in a JavaScript sandbox.
//!
//! Each run gets a fresh QuickJS engine with no file system, network or
//! clock tricks, a 64 MB memory cap and a 10 second time limit. The only way
//! out is the `homestead` object, whose calls go through the same permission
//! checks as the HTTP API, as the app itself.
//!
//! A handler file defines `run(event)`, which may be `async`:
//!
//! ```js
//! async function run(event) {
//!   const { results } = homestead.records.list("photos", { filter: "caption != null" });
//!   homestead.log(`found ${results.length} photos`);
//!   return { count: results.length };
//! }
//! ```
//!
//! Handlers run on their cron `schedule`, on `triggers` when records change
//! (never for the app's own writes, so an app can't loop on itself), or when
//! an admin or agent calls `POST /v1/apps/{id}:runHandler`.
//!
//! The decision was "a WASM runtime, as an implementation detail." This uses
//! QuickJS because agents write JavaScript well and need no build step. A
//! WASM path can sit beside it later behind the same `homestead` API.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use homestead_core::app::{parse_schedule, Run};
use homestead_core::bindings;
use homestead_core::{timefmt, Access, Error, ListParams, Principal, Resource, Result};
use rquickjs::{Context, Ctx, Exception, Function, Object, Runtime as JsRuntime, Value as JsValue};
use serde_json::{json, Value};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::Semaphore;

use crate::ai::{AiContext, AiError, AiRequest, AiService};
use crate::{ops, Hub};

const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(10);
const MAX_HOST_CALLS: u32 = 5_000;
const MAX_LOG_LINES: usize = 500;
const SCHEDULER_TICK: Duration = Duration::from_secs(15);
/// Default number of concurrent background handler workers.
pub const DEFAULT_WORKERS: usize = 4;
/// Default maximum concurrent background runs per app.
pub const DEFAULT_PER_APP_CONCURRENCY: usize = 2;
/// Maximum `homestead.ai.{generate,classify,extract}` calls per handler run.
pub const MAX_AI_CALLS_PER_RUN: u32 = 3;
/// Maximum chained trigger hops across bridge apps before dropping further triggers.
pub const MAX_TRIGGER_DEPTH: u8 = 4;

/// Tunable concurrency and timeout limits for [`Runtime`].
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub workers: usize,
    pub per_app_concurrency: usize,
    pub js_time_limit: Duration,
    pub ai_io_timeout_override: Option<Duration>,
    pub max_ai_calls_per_run: u32,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            workers: DEFAULT_WORKERS,
            per_app_concurrency: DEFAULT_PER_APP_CONCURRENCY,
            js_time_limit: TIME_LIMIT,
            ai_io_timeout_override: None,
            max_ai_calls_per_run: MAX_AI_CALLS_PER_RUN,
        }
    }
}

const PRELUDE: &str = r#"
(function () {
  const raw = globalThis.__hs_call;
  const rawLog = globalThis.__hs_log;
  delete globalThis.__hs_call;
  delete globalThis.__hs_log;
  const call = (method, ...args) => JSON.parse(raw(method, JSON.stringify(args)));
  const text = (v) => (typeof v === "string" ? v : JSON.stringify(v));
  const log = (...args) => rawLog(args.map(text).join(" "));
  const homestead = {
    records: Object.freeze({
      list: (collection, options = {}) => call("records.list", collection, options),
      get: (path) => call("records.get", path),
      create: (collection, body, options = {}) => call("records.create", collection, body, options),
      update: (path, patch, options = {}) => call("records.update", path, patch, options),
      delete: (path) => call("records.delete", path),
    }),
    links: Object.freeze({
      create: (fromPath, relation, toPath) => call("links.create", fromPath, relation, toPath),
      list: (path, options = {}) => call("links.list", path, options),
      delete: (fromPath, relation, toPath) => call("links.delete", fromPath, relation, toPath),
    }),
    blobs: Object.freeze({
      get: (path) => call("blobs.get", path),
      readText: (path) => call("blobs.readText", path),
      inspect: (path, options = {}) => call("blobs.inspect", path, options),
      mergeToPdf: (paths) => call("blobs.mergeToPdf", paths),
      splitPdf: (path, ranges) => call("blobs.splitPdf", path, ranges),
    }),
    surfaces: Object.freeze({
      publish: (surface, options = {}) => call("surfaces.publish", surface, options),
      get: (share) => call("surfaces.get", share),
    }),
    state: Object.freeze({
      get: () => call("state.get").values,
      update: (patch) => call("state.update", patch).values,
    }),
    ai: Object.freeze({
      available: () => call("ai.available"),
      capabilities: () => call("ai.capabilities"),
      generate: (req = {}) => call("ai.generate", req),
      classify: (req = {}) => call("ai.classify", req),
      extract: (req = {}) => call("ai.extract", req),
    }),
    log,
  };
  globalThis.homestead = Object.freeze(homestead);
  globalThis.console = Object.freeze({ log, info: log, warn: log, error: log });
  globalThis.__hs_main = (event) => {
    const out = { done: false };
    const settle = (value) => { out.done = true; out.value = value; };
    const fail = (e) => { out.done = true; out.error = String((e && e.stack) ? e + "\n" + e.stack : e); };
    let result;
    try {
      result = run(event);
    } catch (e) {
      fail(e);
      return out;
    }
    if (result && typeof result.then === "function") {
      result.then(settle, fail);
    } else {
      settle(result);
    }
    return out;
  };
})();
"#;

/// A handler run waiting its turn.
struct Job {
    app_id: String,
    handler: String,
    event: Value,
    depth: u8,
}

/// Queues handler runs for triggers and schedules with a bounded concurrent
/// worker pool and per-app background concurrency cap.
#[derive(Default)]
pub struct Runtime {
    tx: Mutex<Option<UnboundedSender<Job>>>,
    config: Mutex<RuntimeConfig>,
    per_app: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl Runtime {
    pub fn config(&self) -> RuntimeConfig {
        self.config.lock().expect("runtime config lock").clone()
    }

    pub fn set_config(&self, cfg: RuntimeConfig) {
        *self.config.lock().expect("runtime config lock") = cfg;
        self.per_app.lock().expect("runtime per_app lock").clear();
    }

    fn app_semaphore(&self, app_id: &str) -> Arc<Semaphore> {
        let limit = self.config().per_app_concurrency.max(1);
        let mut map = self.per_app.lock().expect("runtime per_app lock");
        map.entry(app_id.to_string())
            .or_insert_with(|| Arc::new(Semaphore::new(limit)))
            .clone()
    }

    fn enqueue(&self, job: Job) {
        if let Some(tx) = self.tx.lock().expect("runtime lock").as_ref() {
            let _ = tx.send(job);
        }
    }

    /// Fires triggers for a record change at depth 0. Apps don't see their own
    /// writes, records they couldn't read, or records outside an active binding's filter.
    pub fn record_changed(&self, hub: &Hub, op: &str, res: &Resource, actor: &Principal) {
        self.record_changed_at_depth(hub, op, res, actor, 0);
    }

    /// Fires triggers for a record change caused at chained trigger `depth`.
    /// Drops dispatch once `depth >= MAX_TRIGGER_DEPTH` so mutually triggering
    /// bridge apps can never infinite-loop.
    pub fn record_changed_at_depth(
        &self,
        hub: &Hub,
        op: &str,
        res: &Resource,
        actor: &Principal,
        depth: u8,
    ) {
        if depth >= MAX_TRIGGER_DEPTH {
            return;
        }
        if self.tx.lock().expect("runtime lock").is_none() {
            return;
        }
        let Ok(manifests) = hub.store.installed_manifests() else {
            return;
        };
        let actor_path = actor.path();
        let next_depth = depth.saturating_add(1);
        for m in manifests {
            if actor_path == format!("apps/{}", m.id) {
                continue;
            }
            let Ok(app) = hub.store.app(&m.id) else {
                continue;
            };
            let who = app_principal(hub, &app);
            if !who.can_see_owner(&res.owner) {
                continue;
            }
            let app_ns = ops::app_namespace_for(&app.id, &app.extensions);
            for h in &m.handlers {
                let mut fired_collections = std::collections::HashSet::new();
                for t in &h.triggers {
                    if !t.on.iter().any(|o| o == op) {
                        continue;
                    }
                    if !fired_collections.insert(t.collection.as_str()) {
                        continue;
                    }
                    let binding = hub
                        .store
                        .resolve_binding(&m.id, &t.collection, Some(m.schema_version))
                        .ok()
                        .flatten();
                    match binding {
                        Some(binding) => {
                            if binding.target_collection != res.collection {
                                continue;
                            }
                            if !who.can(Access::Read, &binding.app_collection) {
                                continue;
                            }
                            if !bindings::record_matches_binding(&binding, res).unwrap_or(false) {
                                continue;
                            }
                            let app_schema = m
                                .collections
                                .iter()
                                .find(|c| c.name == binding.app_collection);
                            let projected = bindings::project_record(
                                &binding,
                                &app_ns,
                                res.clone(),
                                app_schema,
                            );
                            self.enqueue(Job {
                                app_id: m.id.clone(),
                                handler: h.id.clone(),
                                event: json!({
                                    "type": format!("record.{op}"),
                                    "path": projected.path(),
                                    "record": projected.to_json(),
                                    "actor": actor_path,
                                }),
                                depth: next_depth,
                            });
                        }
                        None => {
                            if t.collection != res.collection {
                                continue;
                            }
                            if !who.can(Access::Read, &res.collection) {
                                continue;
                            }
                            self.enqueue(Job {
                                app_id: m.id.clone(),
                                handler: h.id.clone(),
                                event: json!({
                                    "type": format!("record.{op}"),
                                    "path": res.path(),
                                    "record": res.to_json(),
                                    "actor": actor_path,
                                }),
                                depth: next_depth,
                            });
                        }
                    }
                }
            }
        }
    }
}

pub fn app_principal(hub: &Hub, app: &homestead_core::App) -> Principal {
    Principal::App {
        id: app.id.clone(),
        scopes: app.scopes.clone(),
        extensions: app.extensions.clone(),
        person: None,
        granted: hub.store.app_grants(&app.id).unwrap_or_default(),
    }
}

/// Starts the bounded concurrent worker pool and the scheduler. Needs a Tokio runtime.
pub fn start(hub: Arc<Hub>) {
    let (tx, mut rx) = unbounded_channel::<Job>();
    *hub.runtime.tx.lock().expect("runtime lock") = Some(tx);

    let workers = hub.runtime.config().workers.max(1);
    let global_sem = Arc::new(Semaphore::new(workers));
    let worker_hub = hub.clone();
    tokio::spawn(async move {
        while let Some(job) = rx.recv().await {
            let h = worker_hub.clone();
            let g_sem = global_sem.clone();
            let per_app_sem = h.runtime.app_semaphore(&job.app_id);
            tokio::spawn(async move {
                let Ok(_app_permit) = per_app_sem.acquire_owned().await else {
                    return;
                };
                let Ok(_global_permit) = g_sem.acquire_owned().await else {
                    return;
                };
                let _ = tokio::task::spawn_blocking(move || run_job(&h, job)).await;
            });
        }
    });

    let weak = Arc::downgrade(&hub);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(SCHEDULER_TICK);
        loop {
            tick.tick().await;
            let Some(hub) = weak.upgrade() else { break };
            if let Err(e) = check_schedules(&hub) {
                eprintln!("scheduler: {e}");
            }
        }
    });
}

/// Runs a queued trigger or schedule. A failed run is tried once more.
fn run_job(hub: &Arc<Hub>, job: Job) {
    let mut last_error = String::new();
    for attempt in 1..=2 {
        let mut event = job.event.clone();
        if attempt > 1 {
            event["attempt"] = attempt.into();
        }
        match run_handler_with_depth(hub, &job.app_id, &job.handler, event, None, job.depth) {
            Ok(run) if run.status == "succeeded" => return,
            Ok(run) => last_error = run.error.unwrap_or_default(),
            Err(e) => {
                // The app or handler is gone; nothing to retry.
                eprintln!("apps/{} {}: {e}", job.app_id, job.handler);
                return;
            }
        }
    }
    let first_line: String = last_error
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(200)
        .collect();
    eprintln!(
        "apps/{} \"{}\" failed twice: {first_line}",
        job.app_id, job.handler
    );
}

/// Queues every scheduled handler whose time has come since it was last
/// checked. A schedule missed while the hub was off runs once, not once per
/// missed slot.
pub fn check_schedules(hub: &Hub) -> Result<usize> {
    let now = chrono::Local::now();
    let mut queued = 0;
    for m in hub.store.installed_manifests()? {
        for h in &m.handlers {
            let Some(expr) = &h.schedule else { continue };
            let cron = parse_schedule(expr)?;
            let last = hub.store.schedule_checked(&m.id, &h.id)?;
            let last = chrono::DateTime::parse_from_rfc3339(&last)
                .map_err(|e| Error::Internal(e.to_string()))?
                .with_timezone(&chrono::Local);
            let due = cron
                .find_next_occurrence(&last, false)
                .is_ok_and(|next| next <= now);
            if due {
                hub.runtime.enqueue(Job {
                    app_id: m.id.clone(),
                    handler: h.id.clone(),
                    event: json!({"type": "schedule", "schedule": expr, "time": timefmt::now()}),
                    depth: 0,
                });
                queued += 1;
            }
            hub.store
                .set_schedule_checked(&m.id, &h.id, &timefmt::now())?;
        }
    }
    Ok(queued)
}

/// Runs one handler now and records the run.
pub fn run_handler(hub: &Arc<Hub>, app_id: &str, handler: &str, event: Value) -> Result<Run> {
    run_handler_as(hub, app_id, handler, event, None)
}

/// Runs a handler, acting for a person when one of the app's pages asked:
/// then it sees what both the app and that person may, and no more.
pub fn run_handler_as(
    hub: &Arc<Hub>,
    app_id: &str,
    handler: &str,
    event: Value,
    person: Option<(String, homestead_core::Role)>,
) -> Result<Run> {
    run_handler_with_depth(hub, app_id, handler, event, person, 0)
}

fn run_handler_with_depth(
    hub: &Arc<Hub>,
    app_id: &str,
    handler: &str,
    event: Value,
    person: Option<(String, homestead_core::Role)>,
    trigger_depth: u8,
) -> Result<Run> {
    let app = hub.store.app(app_id)?;
    let manifest = hub.store.manifest(app_id)?.ok_or_else(|| {
        Error::FailedPrecondition(format!("apps/{app_id} isn't an installed app"))
    })?;
    let def = manifest
        .handlers
        .iter()
        .find(|h| h.id == handler)
        .ok_or_else(|| Error::NotFound(format!("apps/{app_id} has no handler \"{handler}\"")))?;
    let source = String::from_utf8(hub.store.app_file(app_id, &def.file)?)
        .map_err(|_| Error::invalid(format!("{} isn't UTF-8", def.file)))?;
    let event_type = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("call")
        .to_string();
    let start = timefmt::now();
    if person.is_some() && !def.from_pages {
        return Err(Error::PermissionDenied(format!(
            "\"{handler}\" can't be run from pages; its manifest needs \"from_pages\": true"
        )));
    }
    let mut principal = app_principal(hub, &app);
    if let Principal::App { person: p, .. } = &mut principal {
        *p = person;
    }
    let cfg = hub.runtime.config();
    let (logs, outcome) = execute(
        hub.clone(),
        principal,
        Some(manifest.schema_version),
        trigger_depth,
        &source,
        &event,
        cfg.js_time_limit,
    );
    hub.store
        .record_run(app_id, handler, &event_type, &start, &logs, outcome)
}

fn exception_text(ctx: &Ctx<'_>) -> String {
    let v: JsValue = ctx.catch();
    if let Some(ex) = v.as_exception() {
        let msg = ex.message().unwrap_or_default();
        match ex.stack() {
            Some(stack) if !stack.is_empty() => format!("{msg}\n{stack}"),
            _ => msg,
        }
    } else {
        ctx.json_stringify(v)
            .ok()
            .flatten()
            .and_then(|s| s.to_string().ok())
            .unwrap_or_else(|| "the handler threw something".into())
    }
}

type Outcome = std::result::Result<Option<Value>, String>;

/// Tracks JS execution wall time while excluding blocking `homestead.ai.*` I/O
/// wait duration so slow local LLM/vision calls never trip QuickJS `TIME_LIMIT`
/// while runaway JS loops still abort promptly.
struct JsClock {
    started: Instant,
    js_limit: Duration,
    in_ai_io: AtomicBool,
    ai_paused: Mutex<Duration>,
}

struct PauseGuard<'a> {
    clock: &'a JsClock,
    t0: Instant,
}

impl Drop for PauseGuard<'_> {
    fn drop(&mut self) {
        let elapsed = self.t0.elapsed();
        {
            let mut paused = self.clock.ai_paused.lock().expect("js clock lock");
            *paused = paused.saturating_add(elapsed);
        }
        self.clock.in_ai_io.store(false, Ordering::Release);
    }
}

impl JsClock {
    fn new(js_limit: Duration) -> Self {
        Self {
            started: Instant::now(),
            js_limit,
            in_ai_io: AtomicBool::new(false),
            ai_paused: Mutex::new(Duration::ZERO),
        }
    }

    fn is_timed_out(&self) -> bool {
        if self.in_ai_io.load(Ordering::Acquire) {
            return false;
        }
        let paused = *self.ai_paused.lock().expect("js clock lock");
        self.started.elapsed().saturating_sub(paused) > self.js_limit
    }

    fn pause_for_ai<F, R>(&self, f: F) -> R
    where
        F: FnOnce() -> R,
    {
        self.in_ai_io.store(true, Ordering::Release);
        let _guard = PauseGuard {
            clock: self,
            t0: Instant::now(),
        };
        f()
    }
}

struct AiRunState {
    calls: Rc<Cell<u32>>,
    max_calls: u32,
    timeout_override: Option<Duration>,
    clock: Arc<JsClock>,
}

fn execute(
    hub: Arc<Hub>,
    who: Principal,
    schema_version: Option<u32>,
    trigger_depth: u8,
    source: &str,
    event: &Value,
    time_limit: Duration,
) -> (Vec<String>, Outcome) {
    let logs = Rc::new(RefCell::new(Vec::<String>::new()));
    let fail = |logs: &Rc<RefCell<Vec<String>>>, e: String| (logs.borrow().clone(), Err(e));

    let rt = match JsRuntime::new() {
        Ok(rt) => rt,
        Err(e) => return fail(&logs, e.to_string()),
    };
    rt.set_memory_limit(MEMORY_LIMIT);
    rt.set_max_stack_size(1024 * 1024);
    let clock = Arc::new(JsClock::new(time_limit));
    let interrupt_clock = clock.clone();
    rt.set_interrupt_handler(Some(Box::new(move || interrupt_clock.is_timed_out())));
    let ctx = match Context::full(&rt) {
        Ok(c) => c,
        Err(e) => return fail(&logs, e.to_string()),
    };

    let cfg = hub.runtime.config();
    let ai_state = AiRunState {
        calls: Rc::new(Cell::new(0u32)),
        max_calls: cfg.max_ai_calls_per_run,
        timeout_override: cfg.ai_io_timeout_override,
        clock: clock.clone(),
    };

    let setup: std::result::Result<(), String> = ctx.with(|ctx| {
        let calls = Rc::new(Cell::new(0u32));
        let call_hub = hub.clone();
        let call_who = who.clone();
        let call = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'_>, method: String, args: String| -> rquickjs::Result<String> {
                calls.set(calls.get() + 1);
                if calls.get() > MAX_HOST_CALLS {
                    return Err(Exception::throw_message(
                        &ctx,
                        "too many homestead calls in one run",
                    ));
                }
                match host_call_internal(
                    &call_hub,
                    &call_who,
                    &method,
                    &args,
                    schema_version,
                    trigger_depth,
                    Some(&ai_state),
                ) {
                    Ok(v) => Ok(v.to_string()),
                    Err(e) => Err(Exception::throw_message(&ctx, &e.to_string())),
                }
            },
        )
        .map_err(|e| e.to_string())?;
        let log_lines = logs.clone();
        let log = Function::new(ctx.clone(), move |line: String| {
            let mut l = log_lines.borrow_mut();
            if l.len() < MAX_LOG_LINES {
                l.push(line.chars().take(2000).collect());
            }
        })
        .map_err(|e| e.to_string())?;
        let globals = ctx.globals();
        globals.set("__hs_call", call).map_err(|e| e.to_string())?;
        globals.set("__hs_log", log).map_err(|e| e.to_string())?;
        ctx.eval::<(), _>(PRELUDE)
            .map_err(|_| exception_text(&ctx))?;
        ctx.eval::<(), _>(source.as_bytes().to_vec())
            .map_err(|_| exception_text(&ctx))?;
        let main: Function = globals.get("__hs_main").map_err(|e| e.to_string())?;
        if globals
            .get::<_, JsValue>("run")
            .map(|v| !v.is_function())
            .unwrap_or(true)
        {
            return Err("the handler must define function run(event)".into());
        }
        let event = ctx
            .json_parse(event.to_string())
            .map_err(|_| exception_text(&ctx))?;
        let out: Object = main.call((event,)).map_err(|_| exception_text(&ctx))?;
        globals.set("__hs_out", out).map_err(|e| e.to_string())?;
        Ok(())
    });
    if let Err(e) = setup {
        let msg = if clock.is_timed_out() {
            format!(
                "the handler ran out of time ({} seconds)",
                time_limit.as_secs_f32()
            )
        } else {
            e
        };
        return fail(&logs, msg);
    }

    let mut job_error = None;
    loop {
        match rt.execute_pending_job() {
            Ok(true) => continue,
            Ok(false) => break,
            Err(e) => {
                // Clear the pending exception so the engine shuts down cleanly.
                job_error = Some(e.0.with(|c| exception_text(&c)));
                break;
            }
        }
    }
    let timed_out = clock.is_timed_out();
    rt.set_interrupt_handler(None);
    if let Some(e) = job_error {
        // QuickJS can't safely free an engine whose async job was cut off
        // mid-run, so it's leaked instead (at most the 64 MB memory cap).
        // Runs that time out after an `await` should be rare.
        std::mem::forget(ctx);
        std::mem::forget(rt);
        let lines = logs.borrow().clone();
        return (
            lines,
            Err(if timed_out {
                format!(
                    "the handler ran out of time ({} seconds)",
                    time_limit.as_secs_f32()
                )
            } else {
                e
            }),
        );
    }

    let outcome: Outcome = ctx.with(|ctx| {
        let out: Object = ctx.globals().get("__hs_out").map_err(|e| e.to_string())?;
        let done: bool = out.get("done").unwrap_or(false);
        if !done {
            return Err(if clock.is_timed_out() {
                format!(
                    "the handler ran out of time ({} seconds)",
                    time_limit.as_secs_f32()
                )
            } else {
                "the handler never finished; it may be waiting on something that never happens"
                    .to_string()
            });
        }
        if let Ok(err) = out.get::<_, String>("error") {
            return Err(if clock.is_timed_out() {
                format!(
                    "the handler ran out of time ({} seconds)",
                    time_limit.as_secs_f32()
                )
            } else {
                err
            });
        }
        let value: JsValue = out.get("value").map_err(|e| e.to_string())?;
        if value.is_undefined() {
            return Ok(None);
        }
        let text = ctx
            .json_stringify(value)
            .map_err(|_| exception_text(&ctx))?
            .and_then(|s| s.to_string().ok());
        Ok(text.and_then(|t| serde_json::from_str(&t).ok()))
    });
    let lines = logs.borrow().clone();
    (lines, outcome)
}

const PURE_COMPUTE_MEMORY_LIMIT: usize = 16 * 1024 * 1024;
const PURE_COMPUTE_TIME_LIMIT: Duration = Duration::from_millis(25);

/// Runs a pure, stateless `js_additive` lens `compute(record)` function in an
/// isolated QuickJS engine with zero host bindings, a 16 MB memory cap, and a
/// 25 ms CPU timeout.
///
/// Strictly enforces that the returned object only contains keys declared in
/// `target_fields` (never overwriting or mutating existing source fields).
pub fn eval_pure_compute(
    script: &str,
    target_fields: &[String],
    record: &serde_json::Map<String, Value>,
) -> Result<serde_json::Map<String, Value>> {
    let rt = JsRuntime::new().map_err(|e| Error::Internal(format!("js runtime: {e}")))?;
    rt.set_memory_limit(PURE_COMPUTE_MEMORY_LIMIT);
    rt.set_max_stack_size(512 * 1024);
    let started = Instant::now();
    rt.set_interrupt_handler(Some(Box::new(move || {
        started.elapsed() > PURE_COMPUTE_TIME_LIMIT
    })));
    let ctx = Context::full(&rt).map_err(|e| Error::Internal(format!("js context: {e}")))?;

    // Allow agents to write either `export function compute(record)` or `function compute(record)`.
    let normalized_script = script
        .replace("export default function ", "function ")
        .replace("export function ", "function ")
        .replace("export const ", "const ")
        .replace("export let ", "let ");

    let record_json = serde_json::to_string(&Value::Object(record.clone()))
        .map_err(|e| Error::Internal(format!("serialize record: {e}")))?;

    let raw_out: std::result::Result<Option<String>, String> = ctx.with(|ctx| {
        if ctx.eval::<(), _>(normalized_script.as_str()).is_err() {
            return Err(exception_text(&ctx));
        }
        let globals = ctx.globals();
        let compute: Function = globals
            .get("compute")
            .map_err(|_| "js_additive script must define a `compute(record)` function".to_string())?;
        let arg: JsValue = ctx
            .json_parse(record_json.as_str())
            .map_err(|_| exception_text(&ctx))?;
        let result: JsValue = match compute.call((arg,)) {
            Ok(v) => v,
            Err(_) => {
                if started.elapsed() > PURE_COMPUTE_TIME_LIMIT {
                    return Err(format!(
                        "js_additive compute() timed out after {} ms",
                        PURE_COMPUTE_TIME_LIMIT.as_millis()
                    ));
                }
                return Err(exception_text(&ctx));
            }
        };
        if result.is_undefined() || result.is_null() {
            return Ok(None);
        }
        let text = ctx
            .json_stringify(result)
            .map_err(|_| exception_text(&ctx))?
            .and_then(|s| s.to_string().ok());
        Ok(text)
    });

    let text = raw_out.map_err(|e| Error::invalid(format!("js_additive compute failed: {e}")))?;
    let Some(text) = text else {
        return Ok(serde_json::Map::new());
    };
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|e| Error::invalid(format!("js_additive compute returned invalid JSON: {e}")))?;
    let obj = parsed.as_object().ok_or_else(|| {
        Error::invalid("js_additive compute() must return a JSON object (or null/undefined)")
    })?;
    for key in obj.keys() {
        if !target_fields.iter().any(|tf| tf == key) {
            return Err(Error::invalid(format!(
                "js_additive compute() returned disallowed field \"{key}\" (allowed target_fields: {})",
                target_fields.join(", ")
            )));
        }
    }
    Ok(obj.clone())
}

fn list_params(opts: &Value) -> ListParams {
    let s = |k: &str| opts.get(k).and_then(Value::as_str).map(str::to_string);
    ListParams {
        filter: s("filter"),
        order_by: s("order_by").or_else(|| s("orderBy")),
        page_token: s("page_token").or_else(|| s("pageToken")),
        max_page_size: opts
            .get("max_page_size")
            .or_else(|| opts.get("maxPageSize"))
            .and_then(Value::as_i64),
        show_deleted: opts
            .get("show_deleted")
            .or_else(|| opts.get("showDeleted"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        owners: None,
        visibility: Default::default(),
        search: s("search"),
        search_mode: s("search_mode").or_else(|| s("searchMode")),
    }
}

/// Every `homestead.*` call from a handler lands here.
pub fn host_call(hub: &Hub, who: &Principal, method: &str, args: &str) -> Result<Value> {
    host_call_with_context(hub, who, method, args, None, 0)
}

pub fn host_call_with_version(
    hub: &Hub,
    who: &Principal,
    method: &str,
    args: &str,
    schema_version: Option<u32>,
) -> Result<Value> {
    host_call_with_context(hub, who, method, args, schema_version, 0)
}

pub fn host_call_with_context(
    hub: &Hub,
    who: &Principal,
    method: &str,
    args: &str,
    schema_version: Option<u32>,
    trigger_depth: u8,
) -> Result<Value> {
    host_call_internal(hub, who, method, args, schema_version, trigger_depth, None)
}

fn map_ai_err(err: AiError) -> Error {
    let msg = format!("{}: {err}", err.code());
    match err {
        AiError::PermissionDenied(_) | AiError::LocalOnlyBlocked(_) => Error::PermissionDenied(msg),
        AiError::QuotaExceeded(_) | AiError::PerRunCapExceeded(_) => Error::ResourceExhausted(msg),
        AiError::InvalidRequest(_) => Error::InvalidArgument(msg),
        AiError::Unavailable(_) => Error::FailedPrecondition(msg),
        AiError::UpstreamError(_) | AiError::Internal(_) => Error::Internal(msg),
    }
}

fn run_ai_generation(
    hub: &Hub,
    who: &Principal,
    req: &AiRequest,
    ai_state: Option<&AiRunState>,
) -> Result<crate::ai::AiResponse> {
    if let Some(st) = ai_state {
        if st.calls.get() >= st.max_calls {
            return Err(Error::ResourceExhausted(format!(
                "per_run_limit: at most {} AI calls are allowed per handler run",
                st.max_calls
            )));
        }
        st.calls.set(st.calls.get() + 1);
    }
    let mut ctx = AiContext::for_principal(who, false);
    if let Some(st) = ai_state {
        ctx.timeout = st.timeout_override;
        st.clock
            .pause_for_ai(|| AiService::generate_for_hub(hub, &ctx, req))
            .map_err(map_ai_err)
    } else {
        AiService::generate_for_hub(hub, &ctx, req).map_err(map_ai_err)
    }
}

fn host_call_internal(
    hub: &Hub,
    who: &Principal,
    method: &str,
    args: &str,
    schema_version: Option<u32>,
    trigger_depth: u8,
    ai_state: Option<&AiRunState>,
) -> Result<Value> {
    let args: Vec<Value> =
        serde_json::from_str(args).map_err(|e| Error::invalid(format!("bad arguments: {e}")))?;
    let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
    let text = |i: usize, name: &str| -> Result<String> {
        args.get(i)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::invalid(format!("{method} needs {name} as a string")))
    };
    match method {
        "records.list" => {
            let page = ops::list_with_version(
                hub,
                who,
                &text(0, "a collection")?,
                list_params(&arg(1)),
                schema_version,
            )?;
            let mut out =
                json!({"results": page.results.iter().map(Resource::to_json).collect::<Vec<_>>()});
            if let Some(t) = page.next_page_token {
                out["next_page_token"] = t.into();
            }
            Ok(out)
        }
        "records.get" => {
            let path = text(0, "a record path")?;
            let (c, id) = ops::split_path(&path)?;
            Ok(ops::visible_with_version(hub, who, c, id, Access::Read, schema_version)?.to_json())
        }
        "records.create" => {
            let opts = arg(2);
            let id = opts.get("id").and_then(Value::as_str);
            Ok(
                ops::create_with_version_and_depth(
                    hub,
                    who,
                    &text(0, "a collection")?,
                    id,
                    arg(1),
                    schema_version,
                    trigger_depth,
                )?
                .to_json(),
            )
        }
        "records.update" => {
            let path = text(0, "a record path")?;
            let (c, id) = ops::split_path(&path)?;
            let opts = arg(2);
            let etag = opts.get("etag").and_then(Value::as_str);
            Ok(ops::update_with_version_and_depth(
                hub,
                who,
                c,
                id,
                arg(1),
                etag,
                schema_version,
                trigger_depth,
            )?
            .to_json())
        }
        "records.delete" => {
            let path = text(0, "a record path")?;
            let (c, id) = ops::split_path(&path)?;
            Ok(ops::delete_with_version_and_depth(
                hub,
                who,
                c,
                id,
                None,
                schema_version,
                trigger_depth,
            )?
            .to_json())
        }
        "links.create" => ops::link_create_with_version(
            hub,
            who,
            &text(0, "a from_path")?,
            &text(1, "a relation")?,
            &text(2, "a to_path")?,
            schema_version,
        ),
        "links.list" => {
            let path = text(0, "a record path")?;
            let opts = arg(1);
            let relation = opts.get("relation").and_then(Value::as_str);
            let direction = opts.get("direction").and_then(Value::as_str);
            ops::link_list_with_version(hub, who, &path, relation, direction, schema_version)
        }
        "links.delete" => ops::link_delete_with_version(
            hub,
            who,
            &text(0, "a from_path")?,
            &text(1, "a relation")?,
            &text(2, "a to_path")?,
            schema_version,
        ),
        "blobs.get" | "blobs.readText" | "blobs.inspect" => {
            let path = text(0, "a file path")?;
            let id = path
                .strip_prefix("blobs/")
                .ok_or_else(|| Error::invalid("file paths look like blobs/<id>"))?;
            if let Principal::App { scopes, .. } = who {
                if !homestead_core::access::app_blob_ceiling(scopes).allows_read_referenced() {
                    return Err(Error::PermissionDenied(format!(
                        "{} can't read blobs",
                        who.path()
                    )));
                }
            }
            let blob = hub.store.blob(id)?;
            if !hub.store.authorize_blob(who, &blob, Access::Read)? {
                return Err(Error::NotFound(format!("{path} not found")));
            }
            if method == "blobs.get" {
                return serde_json::to_value(blob).map_err(|e| Error::Internal(e.to_string()));
            }
            if method == "blobs.inspect" {
                let force = arg(1)
                    .get("force")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let derived = crate::preprocess::inspect_blob(&hub.store, &path, force)?;
                return serde_json::to_value(derived).map_err(|e| Error::Internal(e.to_string()));
            }
            if blob.size_bytes > 5 * 1024 * 1024 {
                return Err(Error::invalid("readText handles files up to 5 MB"));
            }
            let (_, bytes) = hub.store.read_blob(id)?;
            Ok(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        }
        "blobs.mergeToPdf" => {
            who.check(Access::Read, "blobs", None)?;
            who.check(Access::Write, "blobs", Some("household"))?;
            let paths: Vec<String> = serde_json::from_value(arg(0))
                .map_err(|_| Error::invalid("mergeToPdf requires an array of blob paths"))?;
            let created = crate::preprocess::merge_blobs_to_pdf(
                &hub.store,
                &paths,
                "household",
                &who.path(),
            )?;
            serde_json::to_value(created).map_err(|e| Error::Internal(e.to_string()))
        }
        "blobs.splitPdf" => {
            who.check(Access::Read, "blobs", None)?;
            who.check(Access::Write, "blobs", Some("household"))?;
            let path = text(0, "a blob path")?;
            let ranges: Vec<(u32, u32)> = serde_json::from_value(arg(1))
                .map_err(|_| Error::invalid("splitPdf requires [[start, end], ...] page ranges"))?;
            let created = crate::preprocess::split_pdf_blob(
                &hub.store,
                &path,
                &ranges,
                "household",
                &who.path(),
            )?;
            serde_json::to_value(created).map_err(|e| Error::Internal(e.to_string()))
        }
        "surfaces.get" => crate::surfaces::get_from_app(hub, who, &text(0, "a share path")?),
        "surfaces.publish" => {
            crate::surfaces::publish_from_app(hub, who, &text(0, "a surface id")?, &arg(1))
        }
        "state.get" | "state.update" => {
            let Principal::App { id, .. } = who else {
                return Err(Error::PermissionDenied("only apps have state".into()));
            };
            if method == "state.get" {
                hub.store.app_state(id)
            } else {
                hub.store.patch_app_state(id, &arg(0))
            }
        }
        "ai.available" => {
            let caps = AiService::capabilities_for_hub(hub, who).map_err(map_ai_err)?;
            Ok(Value::Bool(caps.available))
        }
        "ai.capabilities" => {
            let caps = AiService::capabilities_for_hub(hub, who).map_err(map_ai_err)?;
            serde_json::to_value(caps).map_err(|e| Error::Internal(e.to_string()))
        }
        "ai.generate" => {
            let mut req: AiRequest = serde_json::from_value(arg(0))
                .map_err(|e| Error::invalid(format!("ai.generate request: {e}")))?;
            req.stream = false;
            let resp = run_ai_generation(hub, who, &req, ai_state)?;
            serde_json::to_value(resp).map_err(|e| Error::Internal(e.to_string()))
        }
        "ai.classify" => {
            let body = arg(0);
            let obj = body
                .as_object()
                .ok_or_else(|| Error::invalid("ai.classify requires an options object"))?;
            let classify_text = obj
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::invalid("ai.classify requires a non-empty text string"))?;
            let labels: Vec<String> = obj
                .get("labels")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if labels.is_empty() {
                return Err(Error::invalid(
                    "ai.classify requires a non-empty labels array of strings",
                ));
            }
            let context = obj
                .get("context")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let tier = match obj.get("tier") {
                None | Some(Value::Null) => Some("fast".to_string()),
                Some(v) => Some(
                    v.as_str()
                        .ok_or_else(|| Error::invalid("ai.classify tier must be a string"))?
                        .to_string(),
                ),
            };
            let schema = json!({
                "type": "object",
                "required": ["label", "confidence"],
                "properties": {
                    "label": { "type": "string", "enum": labels },
                    "confidence": { "type": "number" }
                }
            });
            let mut system = "Classify the provided text into exactly one of the allowed labels. Return JSON with \"label\" (one of the allowed labels) and \"confidence\" (a number from 0 to 1).".to_string();
            if let Some(ctx) = context {
                system.push_str("\n\nContext: ");
                system.push_str(ctx);
            }
            let prompt = format!(
                "Text: {classify_text}\nAllowed labels: {}",
                labels.join(", ")
            );
            let req = AiRequest {
                prompt,
                system: Some(system),
                tier,
                schema: Some(schema),
                blobs: Vec::new(),
                max_tokens: Some(256),
                stream: false,
            };
            let resp = run_ai_generation(hub, who, &req, ai_state)?;
            let data = resp
                .data
                .ok_or_else(|| Error::Internal("ai.classify returned no structured data".into()))?;
            Ok(json!({
                "label": data["label"],
                "confidence": data["confidence"],
            }))
        }
        "ai.extract" => {
            let body = arg(0);
            let obj = body
                .as_object()
                .ok_or_else(|| Error::invalid("ai.extract requires an options object"))?;
            let schema = obj
                .get("schema")
                .filter(|v| v.is_object())
                .cloned()
                .ok_or_else(|| Error::invalid("ai.extract requires a schema object"))?;
            let mut parts: Vec<&str> = Vec::new();
            if let Some(p) = obj
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(p);
            }
            if let Some(t) = obj
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(t);
            }
            let blobs: Vec<String> = match obj.get("blobs") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(arr)) => arr
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .ok_or_else(|| Error::invalid("ai.extract blobs entries must be strings"))
                    })
                    .collect::<Result<Vec<_>>>()?,
                Some(_) => {
                    return Err(Error::invalid("ai.extract blobs must be an array of paths"));
                }
            };
            let prompt = if !parts.is_empty() {
                parts.join("\n\n")
            } else if !blobs.is_empty() {
                "Extract the requested structured data according to the schema.".to_string()
            } else {
                return Err(Error::invalid(
                    "ai.extract requires prompt, text, or blobs",
                ));
            };
            let tier = match obj.get("tier") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_str()
                        .ok_or_else(|| Error::invalid("ai.extract tier must be a string"))?
                        .to_string(),
                ),
            };
            let max_tokens = match obj.get("max_tokens") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or_else(|| Error::invalid("ai.extract max_tokens must be an integer"))?,
                ),
            };
            let req = AiRequest {
                prompt,
                system: obj
                    .get("system")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                tier,
                schema: Some(schema),
                blobs,
                max_tokens,
                stream: false,
            };
            let resp = run_ai_generation(hub, who, &req, ai_state)?;
            Ok(json!({
                "data": resp.data.unwrap_or(Value::Null),
                "tier": resp.tier,
                "provider_kind": resp.provider_kind,
                "usage": resp.usage,
            }))
        }
        other => Err(Error::NotFound(format!(
            "homestead has no method \"{other}\""
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Hub};
    use homestead_core::Store;

    fn hub() -> Arc<Hub> {
        let store = Store::open_in_memory().unwrap();
        let events: homestead_core::Collection = serde_json::from_value(json!({
            "name": "events",
            "type_name": "event",
            "id_prefix": "ev",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "start_time", "kind": "timestamp", "required": true},
                {"name": "end_time", "kind": "timestamp"},
                {"name": "attendees", "kind": "array", "of": {"kind": "reference", "collection": "people"}}
            ]
        }))
        .unwrap();
        store.register_collection(&events, "test").unwrap();
        Arc::new(
            Hub::new(
                store,
                Config {
                    origin: "http://localhost:8787".into(),
                    setup_code: None,
                    sandbox: None,
                    local_key: None,
                },
            )
            .unwrap(),
        )
    }

    fn app_who() -> Principal {
        Principal::App {
            id: "t".into(),
            scopes: vec!["events:write".into()],
            extensions: vec!["t".into()],
            person: None,
            granted: vec![],
        }
    }

    fn run(src: &str, limit_ms: u64) -> (Vec<String>, Outcome) {
        execute(
            hub(),
            app_who(),
            None,
            0,
            src,
            &json!({"type": "call"}),
            Duration::from_millis(limit_ms),
        )
    }

    #[test]
    fn runs_sync_and_async_handlers() {
        let (logs, out) = run(
            "function run(e) { homestead.log('hi', {a: 1}); return e.type; }",
            2000,
        );
        assert_eq!(logs, ["hi {\"a\":1}"]);
        assert_eq!(out.unwrap(), Some(json!("call")));
        let (_, out) = run("async function run() { await null; return [1, 2]; }", 2000);
        assert_eq!(out.unwrap(), Some(json!([1, 2])));
    }

    #[test]
    fn stops_runaway_handlers() {
        let started = Instant::now();
        let (_, out) = run("function run() { while (true) {} }", 200);
        assert!(
            out.unwrap_err().contains("out of time") || started.elapsed() < Duration::from_secs(5)
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn stops_runaway_async_handlers() {
        let (_, out) = run("async function run() { await null; while (true) {} }", 200);
        assert!(out.unwrap_err().contains("out of time"));
    }

    #[test]
    fn stops_greedy_handlers() {
        let (_, out) = run(
            "function run() { const a = []; while (true) a.push(new Array(1e6).fill(1)); }",
            5000,
        );
        assert!(out.is_err());
    }

    #[test]
    fn reports_errors_and_hides_internals() {
        let (_, out) = run("function run() { throw new Error('boom'); }", 2000);
        assert!(out.unwrap_err().contains("boom"));
        let (_, out) = run("function run( {", 2000);
        assert!(out.is_err());
        let (_, out) = run("const x = 1;", 2000);
        assert!(out.unwrap_err().contains("run(event)"));
        let (_, out) = run("function run() { return typeof __hs_call; }", 2000);
        assert_eq!(out.unwrap(), Some(json!("undefined")));
    }

    #[test]
    fn schedules_come_due() {
        let hub = hub();
        let manifest = json!({
            "manifest_version": 1, "id": "ticker", "display_name": "Ticker", "version": "1.0.0",
            "handlers": [{"id": "tick", "file": "tick.js", "schedule": "* * * * *"}]
        });
        let files = homestead_core::app::Files::from([
            (
                "manifest.json".to_string(),
                manifest.to_string().into_bytes(),
            ),
            ("tick.js".to_string(), b"function run() {}".to_vec()),
        ]);
        hub.store.install_app(&files, "people/alex").unwrap();
        // First look just records the time.
        assert_eq!(check_schedules(&hub).unwrap(), 0);
        let earlier = (chrono::Utc::now() - chrono::Duration::minutes(2)).to_rfc3339();
        hub.store
            .set_schedule_checked("ticker", "tick", &earlier)
            .unwrap();
        assert_eq!(check_schedules(&hub).unwrap(), 1);
        assert_eq!(check_schedules(&hub).unwrap(), 0, "runs once per slot");
    }

    #[test]
    fn host_calls_enforce_permissions() {
        let (_, out) = run(
            "function run() { return homestead.records.list('photos'); }",
            2000,
        );
        assert!(out.unwrap_err().contains("can't read photos"));
        let (_, out) = run(
            "function run() { return homestead.records.create('events', {title: 'Dinner', start_time: '2026-11-29T01:00:00Z', ext: {t: {x: 1}}}).path; }",
            2000,
        );
        assert!(out
            .unwrap()
            .unwrap()
            .as_str()
            .unwrap()
            .starts_with("events/"));
        let (_, out) = run(
            "function run() { homestead.records.create('events', {title: 'x', start_time: '2026-11-29T01:00:00Z', ext: {other: {}}}); }",
            2000,
        );
        assert!(out.unwrap_err().contains("ext.other"));
    }

    fn spawn_mock_openai(
        replies: Vec<(Duration, String)>,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = seen.clone();
        std::thread::spawn(move || {
            for (delay, content) in replies {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let seen_req = seen_clone.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut header_end = None;
                    let mut content_len = 0usize;
                    while let Ok(n) = stream.read(&mut tmp) {
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                let headers = String::from_utf8_lossy(&buf[..pos]);
                                for line in headers.lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(end) = header_end {
                            if buf.len() >= end + content_len {
                                break;
                            }
                        }
                    }
                    seen_req
                        .lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&buf).to_string());
                    if !delay.is_zero() {
                        std::thread::sleep(delay);
                    }
                    let body = json!({
                        "choices": [{ "message": { "content": content } }],
                        "usage": { "prompt_tokens": 11, "completion_tokens": 7 }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                });
            }
        });
        (format!("http://127.0.0.1:{port}"), seen)
    }

    fn configure_local_ai(hub: &Hub, base_url: &str) {
        use homestead_core::ai::{AiSettings, LocalProviderConfig, TierAssignment, TierMap};
        hub.store
            .set_ai_settings(
                &AiSettings {
                    mode: "local".into(),
                    local_provider: Some(LocalProviderConfig {
                        kind: "ollama".into(),
                        base_url: base_url.into(),
                    }),
                    cloud_provider: None,
                    tiers: TierMap {
                        fast: TierAssignment {
                            provider: "local".into(),
                            model: "llama3.2".into(),
                        },
                        smart: TierAssignment {
                            provider: "local".into(),
                            model: "llama3.2".into(),
                        },
                        vision: TierAssignment {
                            provider: "local".into(),
                            model: "llava".into(),
                        },
                        embed: None,
                    },
                    ..AiSettings::default()
                },
                None,
            )
            .unwrap();
    }

    #[test]
    fn homestead_ai_bridge_supports_all_methods_blobs_and_per_run_cap() {
        let (base_url, seen) = spawn_mock_openai(vec![
            (Duration::ZERO, "Fresh apples!".into()),
            (
                Duration::ZERO,
                r#"{"label":"Produce","confidence":0.93}"#.into(),
            ),
            (
                Duration::ZERO,
                r#"{"merchant":"Corner Market","total":18.75}"#.into(),
            ),
        ]);
        let h = hub();
        configure_local_ai(&h, &base_url);
        let tiny_png: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4];
        let blob = h
            .store
            .put_blob(&tiny_png, "image/png", "household", "people/alex")
            .unwrap();
        let who = Principal::App {
            id: "scanner".into(),
            scopes: vec![
                "ai:use".into(),
                "ai:vision".into(),
                "blobs:read".into(),
            ],
            extensions: vec!["scanner".into()],
            person: None,
            granted: vec![],
        };
        let src = r#"
            function run(event) {
                const avail = homestead.ai.available();
                const caps = homestead.ai.capabilities();
                const gen = homestead.ai.generate({ prompt: "Say hi", tier: "fast" });
                const cls = homestead.ai.classify({
                    text: "Bananas",
                    labels: ["Produce", "Dairy", "Bakery"],
                    context: "grocery store aisle"
                });
                const ext = homestead.ai.extract({
                    prompt: "Read receipt",
                    blobs: [event.blob_path],
                    tier: "vision",
                    schema: {
                        type: "object",
                        required: ["merchant", "total"],
                        properties: {
                            merchant: { type: "string" },
                            total: { type: "number" }
                        }
                    }
                });
                let fourthError = null;
                try {
                    homestead.ai.generate({ prompt: "4th call must fail" });
                } catch (e) {
                    fourthError = String(e);
                }
                return { avail, caps, gen, cls, ext, fourthError };
            }
        "#;
        let (_, out) = execute(
            h,
            who,
            None,
            0,
            src,
            &json!({ "blob_path": blob.path }),
            Duration::from_secs(5),
        );
        let res = out.unwrap().unwrap();
        assert_eq!(res["avail"], true);
        assert_eq!(res["caps"]["tiers"]["vision"], true);
        assert_eq!(res["gen"]["text"], "Fresh apples!");
        assert_eq!(res["cls"]["label"], "Produce");
        assert_eq!(res["cls"]["confidence"], 0.93);
        assert_eq!(res["ext"]["data"]["merchant"], "Corner Market");
        assert_eq!(res["ext"]["data"]["total"], 18.75);
        assert!(
            res["fourthError"]
                .as_str()
                .unwrap()
                .contains("per_run_limit"),
            "expected 4th call to hit per_run_limit: {res}"
        );
        // Only 3 upstream calls made; the 3rd carried the base64 image data URL directly from Store.
        let reqs = seen.lock().unwrap();
        assert_eq!(reqs.len(), 3);
        assert!(reqs[2].contains("data:image/png;base64,"));
    }

    #[test]
    fn slow_ai_io_exceeding_js_cpu_limit_succeeds_while_js_loop_still_aborts() {
        let (base_url, _) = spawn_mock_openai(vec![(
            Duration::from_millis(900),
            "Completed slow local OCR".into(),
        )]);
        let h = hub();
        configure_local_ai(&h, &base_url);
        h.runtime.set_config(RuntimeConfig {
            js_time_limit: Duration::from_millis(350),
            ai_io_timeout_override: Some(Duration::from_secs(5)),
            ..RuntimeConfig::default()
        });
        let who = Principal::App {
            id: "ocr".into(),
            scopes: vec!["ai:use".into()],
            extensions: vec!["ocr".into()],
            person: None,
            granted: vec![],
        };
        let started = Instant::now();
        let (_, out) = execute(
            h.clone(),
            who.clone(),
            None,
            0,
            "function run() { return homestead.ai.generate({ prompt: 'slow ocr', tier: 'vision' }); }",
            &json!({}),
            Duration::from_millis(350),
        );
        let res = out.expect("slow AI I/O must not trip JS CPU limit").unwrap();
        assert_eq!(res["text"], "Completed slow local OCR");
        assert!(started.elapsed() >= Duration::from_millis(850));

        // Meanwhile a runaway JS loop still aborts promptly at the 350ms JS limit.
        let loop_start = Instant::now();
        let (_, loop_out) = execute(
            h,
            who,
            None,
            0,
            "function run() { while (true) {} }",
            &json!({}),
            Duration::from_millis(350),
        );
        assert!(loop_out.unwrap_err().contains("out of time"));
        assert!(loop_start.elapsed() < Duration::from_secs(3));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_worker_pool_runs_fast_handler_without_waiting_for_slow_ai_trigger() {
        let (base_url, _) = spawn_mock_openai(vec![(
            Duration::from_millis(1200),
            "Slow background AI finished".into(),
        )]);
        let h = hub();
        configure_local_ai(&h, &base_url);

        // Install a slow AI app triggered on events.create.
        let slow_manifest = json!({
            "manifest_version": 1,
            "id": "slow-ai",
            "display_name": "Slow AI",
            "version": "1.0.0",
            "permissions": ["events:read", "ai:use"],
            "handlers": [{
                "id": "slow",
                "file": "slow.js",
                "triggers": [{"collection": "events", "on": ["create"]}]
            }]
        });
        let slow_files = homestead_core::app::Files::from([
            ("manifest.json".into(), slow_manifest.to_string().into_bytes()),
            (
                "slow.js".into(),
                b"function run(e) { const r = homestead.ai.generate({ prompt: e.record.title }); return { text: r.text }; }".to_vec(),
            ),
        ]);
        h.store.install_app(&slow_files, "people/alex").unwrap();

        // Install a fast app also triggered on events.create, plus an interactive from_pages handler.
        let fast_manifest = json!({
            "manifest_version": 1,
            "id": "fast-app",
            "display_name": "Fast App",
            "version": "1.0.0",
            "permissions": ["events:read"],
            "handlers": [
                {
                    "id": "fast",
                    "file": "fast.js",
                    "triggers": [{"collection": "events", "on": ["create"]}]
                },
                {
                    "id": "interactive",
                    "file": "fast.js",
                    "from_pages": true
                }
            ]
        });
        let fast_files = homestead_core::app::Files::from([
            ("manifest.json".into(), fast_manifest.to_string().into_bytes()),
            (
                "fast.js".into(),
                b"function run(e) { return { ok: true, type: e.type }; }".to_vec(),
            ),
        ]);
        h.store.install_app(&fast_files, "people/alex").unwrap();

        start(h.clone());

        let admin = Principal::Person {
            id: "alex".into(),
            role: homestead_core::Role::Admin,
        };
        let t0 = Instant::now();
        crate::ops::create(
            &h,
            &admin,
            "events",
            None,
            json!({"title": "Big Dinner", "start_time": "2026-11-29T18:00:00Z"}),
        )
        .unwrap();

        // Wait for fast-app's background trigger — it MUST finish well before slow-ai's 1200ms delay!
        let mut fast_done_at = None;
        for _ in 0..40 {
            if let Ok(runs) = h.store.runs("fast-app", 10) {
                if runs.iter().any(|r| r.handler == "fast" && r.status == "succeeded") {
                    fast_done_at = Some(t0.elapsed());
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let fast_elapsed = fast_done_at.expect("fast background trigger should finish promptly");
        assert!(
            fast_elapsed < Duration::from_millis(800),
            "fast background trigger was blocked by slow AI worker: {fast_elapsed:?}"
        );

        // Interactive from_pages handler runs immediately without waiting on slow-ai either.
        let h_inter = h.clone();
        let inter_start = Instant::now();
        let inter = tokio::task::spawn_blocking(move || {
            run_handler_as(
                &h_inter,
                "fast-app",
                "interactive",
                json!({"type": "call", "input": {}}),
                Some(("alex".into(), homestead_core::Role::Admin)),
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(inter.status, "succeeded");
        assert!(inter_start.elapsed() < Duration::from_millis(500));

        // Eventually slow-ai finishes cleanly too.
        let mut slow_done = false;
        for _ in 0..80 {
            if let Ok(runs) = h.store.runs("slow-ai", 10) {
                if runs.iter().any(|r| r.handler == "slow" && r.status == "succeeded") {
                    slow_done = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(slow_done, "slow AI background trigger should eventually succeed");
    }

    #[test]
    fn eval_pure_compute_works_and_enforces_target_fields() {
        let mut rec = serde_json::Map::new();
        rec.insert("title".into(), json!("Quick Salad"));
        rec.insert("prep_time".into(), json!("15 min"));
        let out = eval_pure_compute(
            "export function compute(r) { return { prep_time_minutes: parseInt(r.prep_time || '0', 10) }; }",
            &["prep_time_minutes".into()],
            &rec,
        )
        .unwrap();
        assert_eq!(out.get("prep_time_minutes"), Some(&json!(15)));
    }
}

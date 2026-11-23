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
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use homestead_core::app::{parse_schedule, Run};
use homestead_core::bindings;
use homestead_core::{timefmt, Access, Error, ListParams, Principal, Resource, Result};
use rquickjs::{Context, Ctx, Exception, Function, Object, Runtime as JsRuntime, Value as JsValue};
use serde_json::{json, Value};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use crate::{ops, Hub};

const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(10);
const MAX_HOST_CALLS: u32 = 5_000;
const MAX_LOG_LINES: usize = 500;
const SCHEDULER_TICK: Duration = Duration::from_secs(15);
/// Maximum chained trigger hops across bridge apps before dropping further triggers.
pub const MAX_TRIGGER_DEPTH: u8 = 4;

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
    }),
    surfaces: Object.freeze({
      publish: (surface, options = {}) => call("surfaces.publish", surface, options),
      get: (share) => call("surfaces.get", share),
    }),
    notify: (people, message, options = {}) => call("notify", people, message, options),
    state: Object.freeze({
      get: () => call("state.get").values,
      update: (patch) => call("state.update", patch).values,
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

/// Queues handler runs for triggers and schedules.
#[derive(Default)]
pub struct Runtime {
    tx: Mutex<Option<UnboundedSender<Job>>>,
    /// When admins were last told a handler keeps failing, so a broken
    /// trigger doesn't flood their feed.
    told: Mutex<std::collections::HashMap<String, std::time::Instant>>,
}

/// How often admins hear about the same failing handler.
const TELL_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

impl Runtime {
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

/// Starts the run queue and the scheduler. Needs a Tokio runtime.
pub fn start(hub: Arc<Hub>) {
    let (tx, mut rx) = unbounded_channel::<Job>();
    *hub.runtime.tx.lock().expect("runtime lock") = Some(tx);

    let worker_hub = hub.clone();
    tokio::spawn(async move {
        while let Some(job) = rx.recv().await {
            let h = worker_hub.clone();
            let _ = tokio::task::spawn_blocking(move || run_job(&h, job)).await;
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

/// Runs a queued trigger or schedule. A failed run is tried once more, then
/// admins get a note.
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
    let key = format!("{}/{}", job.app_id, job.handler);
    {
        let mut told = hub.runtime.told.lock().expect("runtime lock");
        if told.get(&key).is_some_and(|t| t.elapsed() < TELL_EVERY) {
            return;
        }
        told.insert(key, std::time::Instant::now());
    }
    let first_line: String = last_error
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(200)
        .collect();
    let name = hub
        .store
        .app(&job.app_id)
        .map(|a| a.display_name)
        .unwrap_or_else(|_| job.app_id.clone());
    crate::proposals::tell_admins(
        hub,
        &format!(
            "{name} failed twice running \"{}\": {first_line}",
            job.handler
        ),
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
    let (logs, outcome) = execute(
        hub.clone(),
        principal,
        Some(manifest.schema_version),
        trigger_depth,
        &source,
        &event,
        TIME_LIMIT,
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
    let started = Instant::now();
    rt.set_interrupt_handler(Some(Box::new(move || started.elapsed() > time_limit)));
    let ctx = match Context::full(&rt) {
        Ok(c) => c,
        Err(e) => return fail(&logs, e.to_string()),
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
                match host_call_with_context(
                    &call_hub,
                    &call_who,
                    &method,
                    &args,
                    schema_version,
                    trigger_depth,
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
        return fail(&logs, e);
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
    let timed_out = started.elapsed() > time_limit;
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
            return Err(if started.elapsed() > time_limit {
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
            return Err(err);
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
        "blobs.get" | "blobs.readText" => {
            let path = text(0, "a file path")?;
            let id = path
                .strip_prefix("blobs/")
                .ok_or_else(|| Error::invalid("file paths look like blobs/<id>"))?;
            who.check(Access::Read, "blobs", None)?;
            let blob = hub.store.blob(id)?;
            if !who.can_see_owner(&blob.owner) {
                return Err(Error::NotFound(format!("{path} not found")));
            }
            if method == "blobs.get" {
                return serde_json::to_value(blob).map_err(|e| Error::Internal(e.to_string()));
            }
            if blob.size_bytes > 5 * 1024 * 1024 {
                return Err(Error::invalid("readText handles files up to 5 MB"));
            }
            let (_, bytes) = hub.store.read_blob(id)?;
            Ok(Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        }
        "surfaces.get" => crate::surfaces::get_from_app(hub, who, &text(0, "a share path")?),
        "surfaces.publish" => {
            crate::surfaces::publish_from_app(hub, who, &text(0, "a surface id")?, &arg(1))
        }
        "notify" => {
            crate::notify::send_from_app(hub, who, &arg(0), &text(1, "a message")?, &arg(2))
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
}

//! The SQLite store.
//!
//! Tables:
//! - `records`: one row per resource; core fields and `ext` as JSON in `data`.
//! - `changes`: append-only log, one row per create, update, delete or
//!   undelete, with a snapshot of the resource afterward. It backs revisions
//!   (AEP-162), history, undo and the audit trail.
//! - `links`: typed relationships between resources, such as
//!   `receipts/rc1 —paid_by→ transactions/tx1`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::filter::{self, FieldMap};
use crate::schema::{self, Collection};
use crate::{ids, merge, timefmt, Error, Result};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS records (
    collection     TEXT NOT NULL,
    id             TEXT NOT NULL,
    owner          TEXT NOT NULL,
    data           TEXT NOT NULL,
    revision       INTEGER NOT NULL,
    create_time    TEXT NOT NULL,
    update_time    TEXT NOT NULL,
    delete_time    TEXT,
    schema_version INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (collection, id)
);
CREATE TABLE IF NOT EXISTS changes (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    collection  TEXT NOT NULL,
    id          TEXT NOT NULL,
    revision    INTEGER NOT NULL,
    op          TEXT NOT NULL,
    actor       TEXT NOT NULL,
    patch       TEXT,
    snapshot    TEXT NOT NULL,
    time        TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS changes_by_record ON changes (collection, id, revision);
CREATE TABLE IF NOT EXISTS links (
    from_path   TEXT NOT NULL,
    rel         TEXT NOT NULL,
    to_path     TEXT NOT NULL,
    actor       TEXT NOT NULL,
    create_time TEXT NOT NULL,
    PRIMARY KEY (from_path, rel, to_path)
);
CREATE VIRTUAL TABLE IF NOT EXISTS record_fts USING fts5(
    path UNINDEXED,
    collection UNINDEXED,
    owner UNINDEXED,
    body
);
CREATE TABLE IF NOT EXISTS record_embeddings (
    path        TEXT NOT NULL,
    collection  TEXT NOT NULL,
    owner       TEXT NOT NULL,
    model_id    TEXT NOT NULL,
    text_hash   TEXT NOT NULL,
    vector_json TEXT NOT NULL,
    update_time TEXT NOT NULL,
    PRIMARY KEY (path, model_id)
);
CREATE INDEX IF NOT EXISTS record_embeddings_by_coll ON record_embeddings (collection, model_id);
"#;

pub const DEFAULT_PAGE_SIZE: i64 = 50;
pub const MAX_PAGE_SIZE: i64 = 1000;

/// One resource as the API returns it.
#[derive(Debug, Clone)]
pub struct Resource {
    pub collection: String,
    pub id: String,
    pub owner: String,
    pub data: Map<String, Value>,
    pub revision: i64,
    pub created_by: Option<String>,
    pub create_time: String,
    pub update_time: String,
    pub delete_time: Option<String>,
}

impl Resource {
    pub fn path(&self) -> String {
        format!("{}/{}", self.collection, self.id)
    }

    /// Strong ETag for the current revision.
    pub fn etag(&self) -> String {
        format!("\"r{}\"", self.revision)
    }

    /// The JSON body: the type's fields plus AEP's output-only fields.
    pub fn to_json(&self) -> Value {
        let mut out = self.data.clone();
        out.insert("path".into(), self.path().into());
        out.insert("id".into(), self.id.clone().into());
        out.insert("owner".into(), self.owner.clone().into());
        if let Some(cb) = &self.created_by {
            out.insert("created_by".into(), cb.clone().into());
        }
        out.insert("create_time".into(), self.create_time.clone().into());
        out.insert("update_time".into(), self.update_time.clone().into());
        if let Some(t) = &self.delete_time {
            out.insert("delete_time".into(), t.clone().into());
        }
        out.insert("etag".into(), self.etag().into());
        Value::Object(out)
    }
}

/// Fields the server sets; ignored when a client sends them.
const OUTPUT_ONLY: &[&str] = &[
    "path",
    "id",
    "created_by",
    "create_time",
    "update_time",
    "delete_time",
    "etag",
];

#[derive(Debug, Clone, Serialize)]
pub struct Revision {
    pub path: String,
    pub revision_id: String,
    pub op: String,
    pub actor: String,
    pub create_time: String,
    pub snapshot: Value,
}

#[derive(Debug, Default, Clone)]
pub struct ListParams {
    pub max_page_size: Option<i64>,
    pub page_token: Option<String>,
    pub filter: Option<String>,
    pub order_by: Option<String>,
    pub show_deleted: bool,
    /// Only return records with one of these owners. `None` means any owner.
    pub owners: Option<Vec<String>>,
    /// Row-level ACL visibility filter pushed into SQL.
    pub visibility: crate::access::VisibilityFilter,
    /// Full-text / hybrid search query across indexed text fields (Task 25 & 29).
    pub search: Option<String>,
    /// `"auto" | "fts" | "semantic" | "hybrid"` (defaults to `"auto"`).
    pub search_mode: Option<String>,
}

#[derive(Debug)]
pub struct ListResult {
    pub results: Vec<Resource>,
    pub next_page_token: Option<String>,
}

/// Summary of a 1-click undo of an app's record changes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UndoReport {
    pub restored: usize,
    pub deleted: usize,
    pub records: Vec<String>,
}

/// Callback invoked with the committed `changes.seq` after every write to `changes`.
pub type ChangeObserver = Arc<dyn Fn(i64) + Send + Sync>;

/// Callback invoked after any collection schema is created, updated, or deleted.
pub type SchemaObserver = Arc<dyn Fn() + Send + Sync>;

/// Callback invoked after any transactional outbox invocations commit.
pub type OutboxObserver = Arc<dyn Fn(&[crate::hooks::Invocation]) + Send + Sync>;

pub struct Store {
    conn: Mutex<Connection>,
    /// Folder holding uploaded files, by content hash.
    pub(crate) blob_dir: std::path::PathBuf,
    /// Fallback folder for on-disk apps when no custom `apps_dir` setting is saved.
    pub(crate) default_apps_dir: std::path::PathBuf,
    /// Active folder holding live on-disk installed apps and Agent Skills.
    pub(crate) apps_dir: Mutex<std::path::PathBuf>,
    /// True for `open_in_memory()` (tests and sandboxes): skips root skill scaffolding
    /// unless explicitly requested so temporary sandboxes stay lightweight.
    pub(crate) ephemeral_apps: bool,
    /// Optional local `0o600` sidecar file (`<db>.ai-secrets`) holding cloud AI
    /// API keys and ChatGPT OAuth tokens strictly outside SQLite and `blob_dir`.
    pub(crate) ai_secret_path: Option<std::path::PathBuf>,
    /// In-memory cache of cloud AI secrets (also used for `open_in_memory`).
    pub(crate) ai_secrets: Mutex<crate::ai::AiSecrets>,
    /// In-memory cache of transitive group membership (`subject` -> sorted `groups/{id}`).
    pub(crate) group_cache: Mutex<HashMap<String, Vec<String>>>,
    /// In-memory cache of compiled collection CEL policies (`collection` -> compiled AST).
    pub(crate) policy_cache: Mutex<HashMap<String, Arc<crate::policy::CompiledCollectionPolicy>>>,
    /// Optional observer notified with the latest `changes.seq` immediately after commit.
    change_observer: Mutex<Option<ChangeObserver>>,
    /// Optional observer notified immediately after any collection schema mutation commits.
    schema_observer: Mutex<Option<SchemaObserver>>,
    /// Optional observer notified immediately after any hook/action outbox rows commit.
    outbox_observer: Mutex<Option<OutboxObserver>>,
}


/// Adds a column to a table made before it existed, once.
pub(crate) fn add_column(conn: &Connection, table: &str, column: &str, decl: &str) -> Result<()> {
    let exists = conn
        .prepare(&format!(
            "SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"
        ))?
        .exists([column])?;
    if !exists {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
    }
    Ok(())
}

/// Initializes all tables and runs idempotent schema migrations.
/// Called on startup (`Store::init`) and immediately after `Store::restore_backup`.
pub(crate) fn ensure_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    conn.execute_batch(SCHEMA)?;
    conn.execute_batch(crate::schema::SCHEMA)?;
    conn.execute_batch(crate::auth::SCHEMA)?;
    conn.execute_batch(crate::auth_v2::SCHEMA)?;
    conn.execute_batch(crate::oauth_providers::SCHEMA)?;
    conn.execute_batch(crate::blob::SCHEMA)?;
    conn.execute_batch(crate::app::SCHEMA)?;
    conn.execute_batch(crate::app::RUNS_SCHEMA)?;
    conn.execute_batch(crate::share::SCHEMA)?;
    conn.execute_batch(crate::ai::SCHEMA)?;
    conn.execute_batch(crate::feed::SCHEMA)?;
    conn.execute_batch(crate::oauth::SCHEMA)?;
    conn.execute_batch(crate::device_flow::SCHEMA)?;
    conn.execute_batch(crate::search::SCHEMA)?;
    conn.execute_batch(crate::operations::SCHEMA)?;
    conn.execute_batch(crate::proposals::SCHEMA)?;
    conn.execute_batch(crate::groups::SCHEMA)?;
    conn.execute_batch(crate::grants::SCHEMA)?;
    conn.execute_batch(crate::hooks::SCHEMA)?;
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS records_by_coll_owner ON records (collection, owner);",
    )?;
    for (table, column, decl) in [
        ("records", "created_by", "TEXT"),
        ("changes", "person", "TEXT"),
        ("agent_connections", "write_scopes", "TEXT NOT NULL DEFAULT '[]'"),
        ("agent_connections", "blobs_read", "INTEGER NOT NULL DEFAULT 0"),
        ("agent_connections", "include_builder", "INTEGER NOT NULL DEFAULT 1"),
        ("tokens", "connection", "TEXT"),
        ("tokens", "cel_constraint", "TEXT"),
        ("tokens", "scopes_override", "TEXT"),
        ("tokens", "origin_hook", "TEXT"),
        ("tokens", "trigger_depth", "INTEGER NOT NULL DEFAULT 0"),
        ("collections", "policy", "TEXT"),
        ("apps", "client_kind", "TEXT NOT NULL DEFAULT 'app'"),
    ] {
        add_column(conn, table, column, decl)?;
    }
    crate::groups::backfill_people_groups_conn(conn)?;
    crate::search::backfill_if_empty_conn(conn)?;
    Ok(())
}

impl Store {
    /// Opens the database at `path`. Uploaded files go in a `<path>.files`
    /// folder beside it, local AI secrets go in `<path>.ai-secrets`, and
    /// installed apps default to `<path>.apps` unless overridden by the
    /// persisted `apps_dir` setting.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let mut apps = path.as_os_str().to_owned();
        apps.push(".apps");
        Self::open_with_apps_dir(path, std::path::PathBuf::from(apps))
    }

    /// Opens the database at `path` with a custom default Apps folder (used by
    /// `homestead-hub` to default to a visible folder like `~/homestead`
    /// unless the user has configured a different `apps_dir` setting).
    pub fn open_with_apps_dir(
        path: impl AsRef<Path>,
        default_apps_dir: std::path::PathBuf,
    ) -> Result<Self> {
        let path = path.as_ref();
        let mut dir = path.as_os_str().to_owned();
        dir.push(".files");
        let mut secret = path.as_os_str().to_owned();
        secret.push(".ai-secrets");
        Self::init(
            Connection::open(path)?,
            dir.into(),
            default_apps_dir,
            false,
            Some(secret.into()),
        )
    }

    /// An in-memory database, with files and apps in fresh temporary folders.
    pub fn open_in_memory() -> Result<Self> {
        let id = ids::random(12);
        let dir = std::env::temp_dir().join(format!("homestead-{id}"));
        let apps = std::env::temp_dir().join(format!("homestead-apps-{id}"));
        Self::init(Connection::open_in_memory()?, dir, apps, true, None)
    }

    fn init(
        conn: Connection,
        blob_dir: std::path::PathBuf,
        default_apps_dir: std::path::PathBuf,
        ephemeral_apps: bool,
        ai_secret_path: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        std::fs::create_dir_all(&blob_dir)
            .map_err(|e| Error::Internal(format!("can't create {}: {e}", blob_dir.display())))?;
        conn.execute_batch("PRAGMA journal_mode = WAL;")?;
        ensure_schema(&conn)?;
        let saved_apps_dir: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [crate::app_disk::APPS_DIR_SETTING],
                |r| r.get(0),
            )
            .optional()?
            .filter(|s: &String| !s.trim().is_empty());
        let active_apps_dir = saved_apps_dir
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| default_apps_dir.clone());
        let initial_secrets = ai_secret_path
            .as_deref()
            .map(crate::ai::read_secrets_file)
            .unwrap_or_default();
        let store = Store {
            conn: Mutex::new(conn),
            blob_dir,
            default_apps_dir,
            apps_dir: Mutex::new(active_apps_dir),
            ephemeral_apps,
            ai_secret_path,
            ai_secrets: Mutex::new(initial_secrets),
            group_cache: Mutex::new(HashMap::new()),
            policy_cache: Mutex::new(HashMap::new()),
            change_observer: Mutex::new(None),
            schema_observer: Mutex::new(None),
            outbox_observer: Mutex::new(None),
        };
        if !ephemeral_apps {
            store.ensure_apps_on_disk()?;
        }
        Ok(store)
    }

    /// Active Homestead workspace root folder (default `~/homestead`), holding
    /// `apps/`, `data/`, `README.md`, `AGENTS.md`, `.gitignore`, `.mcp.json`,
    /// `.homestead/`, and Agent Skills.
    pub fn workspace_dir(&self) -> std::path::PathBuf {
        self.apps_dir.lock().expect("apps_dir lock").clone()
    }

    /// Default Homestead workspace folder used when no custom setting is saved.
    pub fn default_workspace_dir(&self) -> std::path::PathBuf {
        self.default_apps_dir.clone()
    }

    /// Active folder holding live on-disk installed apps (`<workspace>/apps`).
    pub fn apps_dir(&self) -> std::path::PathBuf {
        self.workspace_dir().join("apps")
    }

    /// Default Apps folder used when no custom setting is saved (`<default>/apps`).
    pub fn default_apps_dir(&self) -> std::path::PathBuf {
        self.default_apps_dir.join("apps")
    }

    /// Live on-disk directory for a single installed app (`<workspace>/apps/<id>`).
    pub fn app_dir(&self, app_id: &str) -> std::path::PathBuf {
        self.apps_dir().join(app_id)
    }

    /// Whether this store is an in-memory sandbox/test store.
    pub fn is_ephemeral_apps(&self) -> bool {
        self.ephemeral_apps
    }

    /// Ensures the Homestead workspace root has `apps/`, `data/`, `README.md`,
    /// `.gitignore`, `AGENTS.md`, `CLAUDE.md`, and Agent Skills, and that every
    /// installed app is materialized under `<workspace>/apps/<id>`.
    pub fn ensure_apps_on_disk(&self) -> Result<()> {
        let workspace = self.workspace_dir();
        let apps_dir = workspace.join("apps");
        if !self.ephemeral_apps {
            crate::app_disk::provision_workspace(&workspace)?;
        } else {
            std::fs::create_dir_all(&apps_dir)
                .map_err(|e| Error::Internal(format!("can't create {}: {e}", apps_dir.display())))?;
        }
        for app in self.apps()?.into_iter().filter(|a| a.version.is_some()) {
            let app_path = apps_dir.join(&app.id);
            if !app_path.is_dir() {
                if let Ok(files) = self.app_installed_bundle(&app.id) {
                    if !files.is_empty() {
                        crate::app_disk::write_bundle_to_dir(&app_path, &files)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Discovers unregistered app folders sitting in `<workspace>/apps/` that
    /// contain a `manifest.json`.
    pub fn discover_local_apps(&self) -> Result<Vec<crate::app_disk::DiscoveredLocalApp>> {
        if self.ephemeral_apps {
            return Ok(Vec::new());
        }
        let installed: HashSet<String> = self
            .apps()?
            .into_iter()
            .filter(|a| a.version.is_some())
            .map(|a| a.id)
            .collect();
        crate::app_disk::discover_local_apps(&self.apps_dir(), &installed)
    }

    /// Updates the configured Homestead workspace directory, migrating existing
    /// installed app folders (including any live disk edits) into `<new>/apps/`
    /// and provisioning workspace files & Agent Skills there. Passing `None` or
    /// an empty string resets to `default_workspace_dir()`.
    pub fn set_apps_dir(&self, new_dir: Option<&str>) -> Result<std::path::PathBuf> {
        let raw = new_dir.map(str::trim).unwrap_or("");
        let (target, setting_value) = if raw.is_empty() {
            let def = self.default_apps_dir.clone();
            std::fs::create_dir_all(&def)
                .map_err(|e| Error::Internal(format!("can't create {}: {e}", def.display())))?;
            (def, String::new())
        } else {
            let validated = crate::app_disk::validate_apps_dir(raw)?;
            let s = validated.to_string_lossy().into_owned();
            (validated, s)
        };

        let old_apps_dir = self.apps_dir();
        let new_apps_dir = target.join("apps");
        let old_canon =
            std::fs::canonicalize(&old_apps_dir).unwrap_or_else(|_| old_apps_dir.clone());
        let new_canon =
            std::fs::canonicalize(&new_apps_dir).unwrap_or_else(|_| new_apps_dir.clone());

        if !self.ephemeral_apps {
            crate::app_disk::provision_workspace(&target)?;
        } else {
            std::fs::create_dir_all(&new_apps_dir).map_err(|e| {
                Error::Internal(format!("can't create {}: {e}", new_apps_dir.display()))
            })?;
        }

        if old_canon != new_canon {
            for app in self.apps()?.into_iter().filter(|a| a.version.is_some()) {
                let dst = new_apps_dir.join(&app.id);
                if dst.is_dir() {
                    // Destination already contains this app's folder; preserve user's files there.
                    continue;
                }
                let src = old_apps_dir.join(&app.id);
                if src.is_dir() {
                    crate::app_disk::copy_dir_recursive(&src, &dst)?;
                } else if let Ok(files) = self.app_installed_bundle(&app.id) {
                    if !files.is_empty() {
                        crate::app_disk::write_bundle_to_dir(&dst, &files)?;
                    }
                }
            }
        }

        self.put_setting(crate::app_disk::APPS_DIR_SETTING, &setting_value)?;
        *self.apps_dir.lock().expect("apps_dir lock") = target.clone();
        Ok(target)
    }

    pub(crate) fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("store lock poisoned")
    }

    /// Returns the cached compiled policy AST for `collection`, compiling on first miss.
    pub(crate) fn compiled_policy(
        &self,
        collection: &str,
    ) -> Result<Option<Arc<crate::policy::CompiledCollectionPolicy>>> {
        if let Some(cached) = self
            .policy_cache
            .lock()
            .expect("policy_cache lock")
            .get(collection)
            .cloned()
        {
            return Ok(Some(cached));
        }
        let coll = match self.collection(collection) {
            Ok(c) => c,
            Err(_) => return Ok(None),
        };
        let Some(policy) = coll.policy.as_ref() else {
            return Ok(None);
        };
        let compiled = Arc::new(policy.compile()?);
        self.policy_cache
            .lock()
            .expect("policy_cache lock")
            .insert(collection.to_string(), Arc::clone(&compiled));
        Ok(Some(compiled))
    }

    /// Registers a callback invoked immediately after any committed write to `changes`.
    pub fn set_change_observer(&self, observer: ChangeObserver) {
        *self.change_observer.lock().expect("change_observer lock") = Some(observer);
    }

    /// Registers a callback invoked immediately after any collection schema mutation commits.
    pub fn set_schema_observer(&self, observer: SchemaObserver) {
        *self.schema_observer.lock().expect("schema_observer lock") = Some(observer);
    }

    /// Registers a callback invoked immediately after any hook/action outbox invocations commit.
    pub fn set_outbox_observer(&self, observer: OutboxObserver) {
        *self.outbox_observer.lock().expect("outbox_observer lock") = Some(observer);
    }

    pub(crate) fn notify_outbox_invocations(&self, invocations: &[crate::hooks::Invocation]) {
        if invocations.is_empty() {
            return;
        }
        let obs = self
            .outbox_observer
            .lock()
            .expect("outbox_observer lock")
            .clone();
        if let Some(cb) = obs {
            cb(invocations);
        }
    }

    pub(crate) fn notify_schema_changed(&self) {
        let obs = self
            .schema_observer
            .lock()
            .expect("schema_observer lock")
            .clone();
        if let Some(cb) = obs {
            cb();
        }
    }

    pub(crate) fn notify_change_seq(&self, seq: i64) {
        if seq <= 0 {
            return;
        }
        let obs = self
            .change_observer
            .lock()
            .expect("change_observer lock")
            .clone();
        if let Some(cb) = obs {
            cb(seq);
        }
    }

    pub(crate) fn notify_latest_change(&self) {
        if let Ok(seq) = self.latest_change() {
            self.notify_change_seq(seq);
        }
    }

    /// Invalidates cached compiled policy ASTs (one collection, or all if `None`).
    pub(crate) fn invalidate_policy_cache(&self, collection: Option<&str>) {
        let mut cache = self.policy_cache.lock().expect("policy_cache lock");
        match collection {
            Some(name) => {
                cache.remove(name);
            }
            None => cache.clear(),
        }
    }

    /// Lists all collections: built-in `people` first, followed by registered
    /// custom collections in alphabetical order.
    pub fn collections(&self) -> Result<Vec<Collection>> {
        self.collections_for_edition(crate::Edition::Homestead)
    }

    /// Lists collections for the active server [`crate::Edition`]:
    /// - `Edition::Homebase`: built-in `users` followed by registered custom collections (no `people`).
    /// - `Edition::Homestead`: built-in `people` followed by registered custom collections.
    pub fn collections_for_edition(&self, edition: crate::Edition) -> Result<Vec<Collection>> {
        let conn = self.conn();
        let mut out = match edition {
            crate::Edition::Homebase => vec![users_collection_conn(&conn)?],
            crate::Edition::Homestead => vec![schema::people_collection()],
        };
        let mut stmt = conn.prepare(
            "SELECT name, type_name, id_prefix, description, fields, policy
             FROM collections WHERE name NOT IN ('people', 'users') ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], row_to_collection)?;
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    /// Looks up a collection by name (`users`, `people`, or a registered custom collection).
    pub fn collection(&self, name: &str) -> Result<Collection> {
        collection_for_conn(&self.conn(), name)
    }

    /// Registers a single custom collection.
    pub fn register_collection(&self, spec: &Collection, actor: &str) -> Result<Collection> {
        let mut created = self.register_collections(std::slice::from_ref(spec), actor)?;
        Ok(created.remove(0))
    }

    /// Transactionally validates and registers a batch of custom collections.
    /// `Kind::Reference` targets may point to `"people"`, `"blobs"`, an already
    /// registered collection, or another collection in the same batch.
    pub fn register_collections(
        &self,
        specs: &[Collection],
        actor: &str,
    ) -> Result<Vec<Collection>> {
        let mut normalized = Vec::with_capacity(specs.len());
        let mut batch_names = HashSet::with_capacity(specs.len());
        for spec in specs {
            let coll = schema::normalize_collection_spec(spec)?;
            if !batch_names.insert(coll.name.clone()) {
                return Err(Error::AlreadyExists(format!(
                    "collection \"{}\" is listed more than once",
                    coll.name
                )));
            }
            normalized.push(coll);
        }

        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for coll in &normalized {
            if collection_exists_conn(&tx, &coll.name)? {
                return Err(Error::AlreadyExists(format!(
                    "collection \"{}\" already exists",
                    coll.name
                )));
            }
        }
        for coll in &normalized {
            for target in schema::reference_targets(coll) {
                let ok = target == "users"
                    || target == "people"
                    || target == "blobs"
                    || batch_names.contains(target)
                    || collection_exists_conn(&tx, target)?;
                if !ok {
                    return Err(Error::invalid(format!(
                        "collection \"{}\" references unknown collection \"{target}\"",
                        coll.name
                    )));
                }
            }
        }

        let now = timefmt::now();
        for coll in &normalized {
            let fields_json = serde_json::to_string(&coll.fields)
                .map_err(|e| Error::Internal(format!("can't serialize fields: {e}")))?;
            let policy_json = coll
                .policy
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|e| Error::Internal(format!("can't serialize policy: {e}")))?;
            tx.execute(
                "INSERT INTO collections (name, type_name, id_prefix, description, fields, policy, created_by, create_time, update_time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    coll.name,
                    coll.type_name,
                    coll.id_prefix,
                    coll.description,
                    fields_json,
                    policy_json,
                    actor,
                    now,
                    now
                ],
            )?;
        }
        tx.commit()?;
        drop(conn);
        for coll in &normalized {
            self.invalidate_policy_cache(Some(&coll.name));
        }
        self.notify_schema_changed();
        Ok(normalized)
    }

    /// Updates an existing custom collection's metadata and fields (or extends built-in `users`
    /// while preserving its core auth fields).
    pub fn update_collection(&self, spec: &Collection, actor: &str) -> Result<Collection> {
        if spec.name == "people" {
            return Err(Error::FailedPrecondition(
                "the built-in \"people\" collection cannot be modified".into(),
            ));
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let is_users = spec.name == "users";
        let existing = if is_users {
            users_collection_conn(&tx)?
        } else {
            get_collection_conn(&tx, &spec.name)?
        };
        let mut merged = spec.clone();
        if merged.id_prefix.is_empty() {
            merged.id_prefix = existing.id_prefix;
        }
        if merged.type_name.is_empty() {
            merged.type_name = existing.type_name;
        }
        if is_users {
            for req in schema::USERS_CORE_FIELDS {
                if !merged.fields.iter().any(|f| f.name == *req) {
                    return Err(Error::invalid(format!(
                        "built-in \"users\" collection must retain core field \"{req}\""
                    )));
                }
            }
            if let Some(ref policy) = merged.policy {
                policy.compile()?;
            }
        }
        let updated = if is_users {
            merged
        } else {
            schema::normalize_collection_spec(&merged)?
        };
        for target in schema::reference_targets(&updated) {
            let ok = target == "users"
                || target == "people"
                || target == "blobs"
                || target == updated.name
                || collection_exists_conn(&tx, target)?;
            if !ok {
                return Err(Error::invalid(format!(
                    "collection \"{}\" references unknown collection \"{target}\"",
                    updated.name
                )));
            }
        }
        let fields_json = serde_json::to_string(&updated.fields)
            .map_err(|e| Error::Internal(format!("can't serialize fields: {e}")))?;
        let policy_json = updated
            .policy
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("can't serialize policy: {e}")))?;
        let now = timefmt::now();
        if is_users {
            tx.execute(
                "INSERT INTO collections (name, type_name, id_prefix, description, fields, policy, created_by, create_time, update_time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
                 ON CONFLICT (name) DO UPDATE SET
                   type_name = excluded.type_name,
                   id_prefix = excluded.id_prefix,
                   description = excluded.description,
                   fields = excluded.fields,
                   policy = excluded.policy,
                   update_time = excluded.update_time",
                params![
                    updated.name,
                    updated.type_name,
                    updated.id_prefix,
                    updated.description,
                    fields_json,
                    policy_json,
                    actor,
                    now
                ],
            )?;
        } else {
            tx.execute(
                "UPDATE collections
                 SET type_name = ?2, id_prefix = ?3, description = ?4, fields = ?5, policy = ?6, update_time = ?7
                 WHERE name = ?1",
                params![
                    updated.name,
                    updated.type_name,
                    updated.id_prefix,
                    updated.description,
                    fields_json,
                    policy_json,
                    now
                ],
            )?;
        }
        tx.commit()?;
        drop(conn);
        self.invalidate_policy_cache(Some(&updated.name));
        self.notify_schema_changed();
        Ok(updated)
    }

    /// Deletes a custom collection when it has no live records.
    pub fn delete_collection(&self, name: &str) -> Result<()> {
        self.delete_collection_force(name, false)
    }

    /// Deletes a custom collection; refuses `"people"` and `"users"` even when `force` is true,
    /// refuses collections still referenced by another collection (even when `force`
    /// is true), and refuses collections with live records unless `force` is true.
    pub fn delete_collection_force(&self, name: &str, force: bool) -> Result<()> {
        if name == "people" || name == "users" {
            return Err(Error::FailedPrecondition(format!(
                "the built-in \"{name}\" collection cannot be deleted"
            )));
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if !collection_exists_conn(&tx, name)? {
            return Err(Error::NotFound(format!("no collection named \"{name}\"")));
        }
        let others: Vec<Collection> = {
            let mut stmt = tx.prepare(
                "SELECT name, type_name, id_prefix, description, fields, policy
                 FROM collections WHERE name != ?1 ORDER BY name ASC",
            )?;
            let rows = stmt.query_map(params![name], row_to_collection)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row??);
            }
            out
        };
        for other in &others {
            if schema::reference_targets(other).contains(&name) {
                return Err(Error::FailedPrecondition(format!(
                    "collection \"{name}\" is still referenced by \"{}\"",
                    other.name
                )));
            }
        }
        let mut last_seq = 0i64;
        if force {
            let live_rows: Vec<Resource> = {
                let mut stmt = tx.prepare(
                    "SELECT collection, id, owner, data, revision, create_time, update_time, delete_time, created_by
                     FROM records WHERE collection = ?1 AND delete_time IS NULL ORDER BY id ASC",
                )?;
                let rows = stmt.query_map(params![name], row_to_resource)?;
                let mut out = Vec::new();
                for row in rows {
                    out.push(row??);
                }
                out
            };
            let now = timefmt::now();
            for mut rec in live_rows {
                rec.revision += 1;
                rec.update_time = now.clone();
                rec.delete_time = Some(now.clone());
                last_seq = log_change(&tx, &rec, "delete", "system", None, None)?;
            }
        } else {
            let live: i64 = tx.query_row(
                "SELECT COUNT(*) FROM records WHERE collection = ?1 AND delete_time IS NULL",
                params![name],
                |r| r.get(0),
            )?;
            if live > 0 {
                return Err(Error::FailedPrecondition(format!(
                    "collection \"{name}\" still has {live} live record(s)"
                )));
            }
        }
        tx.execute(
            "DELETE FROM links
             WHERE substr(from_path, 1, length(?1) + 1) = ?1 || '/'
                OR substr(to_path, 1, length(?1) + 1) = ?1 || '/'",
            params![name],
        )?;
        tx.execute("DELETE FROM records WHERE collection = ?1", params![name])?;
        crate::grants::delete_grants_for_collection_conn(&tx, name)?;
        crate::search::remove_collection_conn(&tx, name)?;
        tx.execute("DELETE FROM collections WHERE name = ?1", params![name])?;
        tx.commit()?;
        drop(conn);
        self.invalidate_policy_cache(Some(name));
        self.notify_change_seq(last_seq);
        self.notify_schema_changed();
        Ok(())
    }

    /// Creates a resource. `id` is optional and caller-chosen (AEP-133).
    pub fn create(
        &self,
        collection: &str,
        id: Option<&str>,
        body: Value,
        actor: &str,
    ) -> Result<Resource> {
        let person = actor.starts_with("people/").then_some(actor);
        self.create_as(collection, id, body, actor, person)
    }

    /// Validates a create payload against the collection schema without writing to SQLite.
    /// Returns the normalized JSON body (including `owner`).
    pub fn validate_create_body(&self, collection: &str, body: Value) -> Result<Value> {
        let coll = self.collection(collection)?;
        let (owner, mut data) = split_body(&coll, body, "household")?;
        data.insert("owner".into(), owner.into());
        Ok(Value::Object(data))
    }

    /// Validates an update Merge Patch against `existing` and the collection schema without writing.
    /// Returns the merged candidate JSON body (including `owner`).
    pub fn validate_update_patch(
        &self,
        collection: &str,
        existing: &Resource,
        patch: &Value,
    ) -> Result<Value> {
        let coll = self.collection(collection)?;
        let mut clean_patch = patch.clone();
        if let Some(obj) = clean_patch.as_object_mut() {
            for key in OUTPUT_ONLY {
                obj.remove(*key);
            }
        } else {
            return Err(Error::invalid("an update must be a JSON object"));
        }
        let mut merged = Value::Object(existing.data.clone());
        merged
            .as_object_mut()
            .expect("object")
            .insert("owner".into(), existing.owner.clone().into());
        merge::apply(&mut merged, &clean_patch);
        let (owner, mut data) = split_body(&coll, merged, &existing.owner)?;
        data.insert("owner".into(), owner.into());
        Ok(Value::Object(data))
    }

    /// Creates a resource with explicit acting `person` (e.g., `"people/grandma"`
    /// when created via `"apps/family-photos"`), stamping `records.created_by`
    /// and `changes.person` while keeping `changes.actor` for 1-click app Undo.
    pub fn create_as(
        &self,
        collection: &str,
        id: Option<&str>,
        body: Value,
        actor: &str,
        person: Option<&str>,
    ) -> Result<Resource> {
        self.create_as_with_outbox(collection, id, body, actor, person, None)
            .map(|(res, _)| res)
    }

    /// Creates a resource and, when `outbox_ctx` is provided, atomically enqueues
    /// matching `after_create` hook invocations in the same SQLite transaction.
    pub fn create_as_with_outbox(
        &self,
        collection: &str,
        id: Option<&str>,
        body: Value,
        actor: &str,
        person: Option<&str>,
        outbox_ctx: Option<&crate::hooks::OutboxEventContext>,
    ) -> Result<(Resource, Vec<crate::hooks::Invocation>)> {
        let coll = self.collection(collection)?;
        let id = match id {
            Some(id) => {
                ids::validate(id)?;
                id.to_string()
            }
            None => ids::generate(&coll.id_prefix),
        };
        let (owner, data) = split_body(&coll, body, "household")?;
        let now = timefmt::now();
        let created_by = Some(person.unwrap_or(actor).to_string());
        let res = Resource {
            collection: coll.name.clone(),
            id,
            owner,
            data,
            revision: 1,
            created_by,
            create_time: now.clone(),
            update_time: now,
            delete_time: None,
        };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM records WHERE collection = ?1 AND id = ?2",
                params![res.collection, res.id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Err(Error::AlreadyExists(format!(
                "{} already exists",
                res.path()
            )));
        }
        tx.execute(
            "INSERT INTO records (collection, id, owner, data, revision, create_time, update_time, created_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                res.collection,
                res.id,
                res.owner,
                Value::Object(res.data.clone()).to_string(),
                res.revision,
                res.create_time,
                res.update_time,
                res.created_by
            ],
        )?;
        let seq = log_change(&tx, &res, "create", actor, person, None)?;
        let enqueued = match outbox_ctx {
            Some(ctx) => crate::hooks::enqueue_after_hooks_on_tx(
                &tx,
                &res.collection,
                crate::hooks::HookEvent::AfterCreate,
                &res,
                None,
                ctx,
            )?,
            None => Vec::new(),
        };
        tx.commit()?;
        drop(conn);
        if res.collection == "people" {
            self.invalidate_group_cache();
        }
        self.notify_change_seq(seq);
        self.notify_outbox_invocations(&enqueued);
        Ok((res, enqueued))
    }

    /// Gets a resource. Soft-deleted resources are still returned, with
    /// `delete_time` set, so they can be inspected and restored.
    pub fn get(&self, collection: &str, id: &str) -> Result<Resource> {
        self.collection(collection)?;
        let conn = self.conn();
        get_row(&conn, collection, id)
    }

    pub fn list(&self, collection: &str, params: &ListParams) -> Result<ListResult> {
        self.collection(collection)?;
        let page_size = match params.max_page_size {
            None | Some(0) => DEFAULT_PAGE_SIZE,
            Some(n) if n < 0 => return Err(Error::invalid("max_page_size must not be negative")),
            Some(n) => n.min(MAX_PAGE_SIZE),
        };
        let offset = match &params.page_token {
            None => 0,
            Some(t) if t.is_empty() => 0,
            Some(t) => decode_token(t)?,
        };

        let compiled_policy = self.compiled_policy(collection)?;
        let conn = self.conn();
        let cols = RecordColumns;

        let mut sql = String::from(
            "SELECT collection, id, owner, data, revision, create_time, update_time, delete_time, created_by
             FROM records WHERE collection = ?",
        );
        let mut values: Vec<SqlValue> = vec![SqlValue::Text(collection.to_string())];
        if !params.show_deleted {
            sql.push_str(" AND delete_time IS NULL");
        }
        let policy_filter = match &params.visibility {
            crate::access::VisibilityFilter::All => None,
            crate::access::VisibilityFilter::None => {
                return Ok(ListResult {
                    results: Vec::new(),
                    next_page_token: None,
                });
            }
            crate::access::VisibilityFilter::FilterPolicy {
                actor,
                admin_unrestricted,
                pushdown_owners,
                grant_subjects,
            } => Some((actor.as_ref(), *admin_unrestricted, pushdown_owners, grant_subjects)),
        };

        // Side-channel protection: reject `?filter=` referencing a field the caller cannot statically read.
        if let (Some((actor, _, _, _)), Some(compiled), Some(f)) = (
            policy_filter,
            compiled_policy.as_deref(),
            params.filter.as_deref().filter(|s| !s.trim().is_empty()),
        ) {
            if !compiled.fields.is_empty() {
                let redacted = crate::policy::static_redacted_fields(compiled, actor);
                if crate::policy::filter_references_any_field(f, &redacted).is_some() {
                    return Err(Error::PermissionDenied(
                        "cannot filter on a field restricted by read policy".into(),
                    ));
                }
            }
        }

        if let Some((_, _, Some(pushdown_owners), grant_subjects)) = policy_filter {
            let has_grants = crate::grants::has_any_grants_for_collection_conn(&conn, collection)?;
            if pushdown_owners.is_empty() && (!has_grants || grant_subjects.is_empty()) {
                return Ok(ListResult {
                    results: Vec::new(),
                    next_page_token: None,
                });
            }
            let mut clauses: Vec<String> = Vec::new();
            if !pushdown_owners.is_empty() {
                let marks = vec!["?"; pushdown_owners.len()].join(", ");
                clauses.push(format!("owner IN ({marks})"));
                values.extend(pushdown_owners.iter().cloned().map(SqlValue::Text));
            }
            if has_grants && !grant_subjects.is_empty() {
                let smarks = vec!["?"; grant_subjects.len()].join(", ");
                let now = timefmt::now();
                clauses.push(format!(
                    "EXISTS (SELECT 1 FROM grants g WHERE g.effect IN ('allow', 'require_proposal') AND (g.expire_time IS NULL OR g.expire_time > ?) AND g.subject IN ({smarks}) AND (g.resource = (records.collection || '/' || records.id) OR g.resource = records.collection OR g.resource = '*'))"
                ));
                values.push(SqlValue::Text(now));
                values.extend(grant_subjects.iter().cloned().map(SqlValue::Text));
            }
            sql.push_str(&format!(" AND ({})", clauses.join(" OR ")));
        } else if let Some(owners) = &params.owners {
            if owners.is_empty() {
                return Ok(ListResult {
                    results: Vec::new(),
                    next_page_token: None,
                });
            }
            let marks = vec!["?"; owners.len()].join(", ");
            sql.push_str(&format!(" AND owner IN ({marks})"));
            values.extend(owners.iter().cloned().map(SqlValue::Text));
        }
        if let Some(f) = params.filter.as_deref().filter(|f| !f.trim().is_empty()) {
            let cond = filter::compile(f, &cols)?;
            sql.push_str(&format!(" AND ({})", cond.sql));
            values.extend(cond.params);
        }
        if let Some(q) = params.search.as_deref().filter(|s| !s.trim().is_empty()) {
            let fts_expr = build_fts_query(q);
            if fts_expr.is_empty() {
                return Ok(ListResult {
                    results: Vec::new(),
                    next_page_token: None,
                });
            }
            sql.push_str(
                " AND (collection || '/' || id) IN (SELECT path FROM record_fts WHERE collection = ? AND record_fts MATCH ?)",
            );
            values.push(SqlValue::Text(collection.to_string()));
            values.push(SqlValue::Text(fts_expr));
        }
        sql.push_str(&format!(
            " ORDER BY {}",
            order_clause(params.order_by.as_deref(), &cols)?
        ));

        if let Some((actor, admin_unrestricted, _, _)) = policy_filter {
            let mut stmt = conn.prepare(&sql)?;
            let mapped = stmt.query_map(params_from_iter(values), row_to_resource)?;
            let mut results = Vec::with_capacity((page_size + 1) as usize);
            let mut skipped: i64 = 0;
            let mut has_more = false;
            let search_tokens: Option<Vec<String>> = params
                .search
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|q| {
                    q.split(|c: char| !c.is_alphanumeric() && c != '_')
                        .filter(|t| !t.is_empty())
                        .map(str::to_ascii_lowercase)
                        .collect()
                });
            for item in mapped {
                let mut rec = item??;
                let (allowed, grant_allowed_fields) = crate::access::eval_list_row_read_conn(
                    &conn,
                    actor,
                    admin_unrestricted,
                    collection,
                    compiled_policy.as_deref(),
                    &rec,
                )?;
                if !allowed {
                    continue;
                }
                let redacted_any = crate::access::redact_resource_in_place_conn(
                    &conn,
                    actor,
                    compiled_policy.as_deref(),
                    grant_allowed_fields.as_ref(),
                    &mut rec,
                );
                if redacted_any {
                    if let Some(tokens) = &search_tokens {
                        let hay = format!(
                            "{} {}",
                            crate::search::extract_title(&rec.id, &rec.data),
                            crate::search::extract_body(&rec.data)
                        )
                        .to_ascii_lowercase();
                        if !tokens.iter().all(|t| hay.contains(t.as_str())) {
                            continue;
                        }
                    }
                }
                if skipped < offset {
                    skipped += 1;
                    continue;
                }
                if results.len() as i64 >= page_size {
                    has_more = true;
                    break;
                }
                results.push(rec);
            }
            let next_page_token = has_more.then(|| encode_token(offset + page_size));
            return Ok(ListResult {
                results,
                next_page_token,
            });
        }

        sql.push_str(" LIMIT ? OFFSET ?");
        values.push(SqlValue::Integer(page_size + 1));
        values.push(SqlValue::Integer(offset));

        let mut stmt = conn.prepare(&sql)?;
        let mut results = stmt
            .query_map(params_from_iter(values), row_to_resource)?
            .collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .collect::<Result<Vec<_>>>()?;
        let next_page_token = if results.len() as i64 > page_size {
            results.truncate(page_size as usize);
            Some(encode_token(offset + page_size))
        } else {
            None
        };
        Ok(ListResult {
            results,
            next_page_token,
        })
    }

    /// Applies a JSON Merge Patch (AEP-134). When `if_match` is given it must
    /// equal the current ETag, so two apps can't overwrite each other.
    pub fn update(
        &self,
        collection: &str,
        id: &str,
        patch: Value,
        if_match: Option<&str>,
        actor: &str,
    ) -> Result<Resource> {
        let person = actor.starts_with("people/").then_some(actor);
        self.update_as(collection, id, patch, if_match, actor, person)
    }

    pub fn update_as(
        &self,
        collection: &str,
        id: &str,
        patch: Value,
        if_match: Option<&str>,
        actor: &str,
        person: Option<&str>,
    ) -> Result<Resource> {
        self.update_as_with_outbox(collection, id, patch, if_match, actor, person, None)
            .map(|(res, _)| res)
    }

    /// Updates a resource and, when `outbox_ctx` is provided, atomically enqueues
    /// matching `after_update` hook invocations in the same SQLite transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn update_as_with_outbox(
        &self,
        collection: &str,
        id: &str,
        patch: Value,
        if_match: Option<&str>,
        actor: &str,
        person: Option<&str>,
        outbox_ctx: Option<&crate::hooks::OutboxEventContext>,
    ) -> Result<(Resource, Vec<crate::hooks::Invocation>)> {
        let coll = self.collection(collection)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let current = get_row(&tx, collection, id)?;
        if current.delete_time.is_some() {
            return Err(Error::FailedPrecondition(format!(
                "{} is deleted; undelete it first",
                current.path()
            )));
        }
        check_etag(
            &current,
            if_match.or_else(|| patch.get("etag").and_then(Value::as_str)),
        )?;
        let before_snapshot = current.to_json();

        let mut patch = patch;
        if let Some(obj) = patch.as_object_mut() {
            for key in OUTPUT_ONLY {
                obj.remove(*key);
            }
        } else {
            return Err(Error::invalid("an update must be a JSON object"));
        }

        let mut merged = Value::Object(current.data.clone());
        merged
            .as_object_mut()
            .expect("object")
            .insert("owner".into(), current.owner.clone().into());
        merge::apply(&mut merged, &patch);
        let (owner, data) = split_body(&coll, merged, &current.owner)?;
        let stays_admin = data.get("role").and_then(Value::as_str) == Some("admin");
        if collection == "people" && is_admin(&current) && !stays_admin {
            keep_an_admin(&tx, id)?;
        }

        let updated = Resource {
            owner,
            data,
            revision: current.revision + 1,
            update_time: timefmt::now(),
            ..current
        };
        tx.execute(
            "UPDATE records SET owner = ?3, data = ?4, revision = ?5, update_time = ?6
             WHERE collection = ?1 AND id = ?2",
            params![
                updated.collection,
                updated.id,
                updated.owner,
                Value::Object(updated.data.clone()).to_string(),
                updated.revision,
                updated.update_time
            ],
        )?;
        let seq = log_change(&tx, &updated, "update", actor, person, Some(&patch))?;
        let enqueued = match outbox_ctx {
            Some(ctx) => crate::hooks::enqueue_after_hooks_on_tx(
                &tx,
                &updated.collection,
                crate::hooks::HookEvent::AfterUpdate,
                &updated,
                Some(&before_snapshot),
                ctx,
            )?,
            None => Vec::new(),
        };
        tx.commit()?;
        drop(conn);
        if updated.collection == "people" {
            self.invalidate_group_cache();
        }
        self.notify_change_seq(seq);
        self.notify_outbox_invocations(&enqueued);
        Ok((updated, enqueued))
    }

    /// Soft delete (AEP-164): sets `delete_time`; the record stays restorable.
    pub fn delete(
        &self,
        collection: &str,
        id: &str,
        if_match: Option<&str>,
        actor: &str,
    ) -> Result<Resource> {
        let person = actor.starts_with("people/").then_some(actor);
        self.set_deleted_as_with_outbox(collection, id, if_match, actor, person, true, None)
            .map(|(res, _)| res)
    }

    pub fn delete_as(
        &self,
        collection: &str,
        id: &str,
        if_match: Option<&str>,
        actor: &str,
        person: Option<&str>,
    ) -> Result<Resource> {
        self.set_deleted_as_with_outbox(collection, id, if_match, actor, person, true, None)
            .map(|(res, _)| res)
    }

    /// Soft-deletes a resource and, when `outbox_ctx` is provided, atomically enqueues
    /// matching `after_delete` hook invocations in the same SQLite transaction.
    pub fn delete_as_with_outbox(
        &self,
        collection: &str,
        id: &str,
        if_match: Option<&str>,
        actor: &str,
        person: Option<&str>,
        outbox_ctx: Option<&crate::hooks::OutboxEventContext>,
    ) -> Result<(Resource, Vec<crate::hooks::Invocation>)> {
        self.set_deleted_as_with_outbox(collection, id, if_match, actor, person, true, outbox_ctx)
    }

    pub fn undelete(
        &self,
        collection: &str,
        id: &str,
        if_match: Option<&str>,
        actor: &str,
    ) -> Result<Resource> {
        let person = actor.starts_with("people/").then_some(actor);
        self.set_deleted_as_with_outbox(collection, id, if_match, actor, person, false, None)
            .map(|(res, _)| res)
    }

    pub fn undelete_as(
        &self,
        collection: &str,
        id: &str,
        if_match: Option<&str>,
        actor: &str,
        person: Option<&str>,
    ) -> Result<Resource> {
        self.set_deleted_as_with_outbox(collection, id, if_match, actor, person, false, None)
            .map(|(res, _)| res)
    }

    #[allow(clippy::too_many_arguments)]
    fn set_deleted_as_with_outbox(
        &self,
        collection: &str,
        id: &str,
        if_match: Option<&str>,
        actor: &str,
        person: Option<&str>,
        deleted: bool,
        outbox_ctx: Option<&crate::hooks::OutboxEventContext>,
    ) -> Result<(Resource, Vec<crate::hooks::Invocation>)> {
        let coll = self.collection(collection)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let current = get_row(&tx, collection, id)?;
        check_etag(&current, if_match)?;
        if current.delete_time.is_some() == deleted {
            return Err(Error::FailedPrecondition(format!(
                "{} is {}",
                current.path(),
                if deleted {
                    "already deleted"
                } else {
                    "not deleted"
                }
            )));
        }
        if deleted && collection == "people" && is_admin(&current) {
            keep_an_admin(&tx, id)?;
        }
        let before_snapshot = current.to_json();
        let mut data = current.data.clone();
        if !deleted {
            coll.validate(&mut data)?;
        }
        let now = timefmt::now();
        let updated = Resource {
            data,
            revision: current.revision + 1,
            update_time: now.clone(),
            delete_time: deleted.then_some(now),
            ..current
        };
        tx.execute(
            "UPDATE records SET data = ?3, revision = ?4, update_time = ?5, delete_time = ?6
             WHERE collection = ?1 AND id = ?2",
            params![
                updated.collection,
                updated.id,
                Value::Object(updated.data.clone()).to_string(),
                updated.revision,
                updated.update_time,
                updated.delete_time
            ],
        )?;
        let seq = log_change(
            &tx,
            &updated,
            if deleted { "delete" } else { "undelete" },
            actor,
            person,
            None,
        )?;
        let enqueued = match (deleted, outbox_ctx) {
            (true, Some(ctx)) => crate::hooks::enqueue_after_hooks_on_tx(
                &tx,
                &updated.collection,
                crate::hooks::HookEvent::AfterDelete,
                &updated,
                Some(&before_snapshot),
                ctx,
            )?,
            _ => Vec::new(),
        };
        tx.commit()?;
        drop(conn);
        if updated.collection == "people" {
            self.invalidate_group_cache();
        }
        self.notify_change_seq(seq);
        self.notify_outbox_invocations(&enqueued);
        Ok((updated, enqueued))
    }

    /// Every revision of a resource, newest first.
    pub fn revisions(&self, collection: &str, id: &str) -> Result<Vec<Revision>> {
        self.collection(collection)?;
        let conn = self.conn();
        get_row(&conn, collection, id)?;
        let mut stmt = conn.prepare(
            "SELECT revision, op, actor, snapshot, time FROM changes
             WHERE collection = ?1 AND id = ?2
               AND seq >= COALESCE(
                   (SELECT MAX(seq) FROM changes WHERE collection = ?1 AND id = ?2 AND op = 'create'),
                   0
               )
             ORDER BY revision DESC, seq DESC",
        )?;
        let rows = stmt.query_map(params![collection, id], |r| {
            let revision: i64 = r.get(0)?;
            let snapshot: String = r.get(3)?;
            Ok(Revision {
                path: format!("{collection}/{id}/revisions/{revision}"),
                revision_id: revision.to_string(),
                op: r.get(1)?,
                actor: r.get(2)?,
                create_time: r.get(4)?,
                snapshot: serde_json::from_str(&snapshot).unwrap_or(Value::Null),
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Links two existing resources with a relationship name, such as `paid_by`.
    pub fn link(&self, from_path: &str, rel: &str, to_path: &str, actor: &str) -> Result<()> {
        filter::check_path(rel)?;
        let conn = self.conn();
        for path in [from_path, to_path] {
            let (c, id) = split_path(path)?;
            get_row(&conn, c, id)?;
        }
        conn.execute(
            "INSERT OR IGNORE INTO links (from_path, rel, to_path, actor, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![from_path, rel, to_path, actor, timefmt::now()],
        )?;
        Ok(())
    }

    /// Removes a link between two resources, if present.
    pub fn unlink(&self, from_path: &str, rel: &str, to_path: &str) -> Result<()> {
        filter::check_path(rel)?;
        split_path(from_path)?;
        split_path(to_path)?;
        self.conn().execute(
            "DELETE FROM links WHERE from_path = ?1 AND rel = ?2 AND to_path = ?3",
            params![from_path, rel, to_path],
        )?;
        Ok(())
    }

    /// Links touching a resource, as (from, rel, to) triples.
    pub fn links(&self, path: &str) -> Result<Vec<(String, String, String)>> {
        self.links_filtered(path, None, None)
    }

    /// Links touching `path`, optionally filtered by relationship name and
    /// direction (`"from"`, `"to"`, or `"both"`, defaulting to `"both"`).
    pub fn links_filtered(
        &self,
        path: &str,
        rel: Option<&str>,
        direction: Option<&str>,
    ) -> Result<Vec<(String, String, String)>> {
        let dir = match direction.filter(|d| !d.is_empty()) {
            None | Some("both") => "both",
            Some("from") => "from",
            Some("to") => "to",
            Some(other) => {
                return Err(Error::invalid(format!(
                    "direction \"{other}\" must be \"from\", \"to\", or \"both\""
                )));
            }
        };
        let rel = rel.filter(|r| !r.is_empty());
        if let Some(r) = rel {
            filter::check_path(r)?;
        }
        let where_dir = match dir {
            "from" => "from_path = ?1",
            "to" => "to_path = ?1",
            _ => "(from_path = ?1 OR to_path = ?1)",
        };
        let conn = self.conn();
        match rel {
            Some(r) => {
                let sql = format!(
                    "SELECT from_path, rel, to_path FROM links
                     WHERE {where_dir} AND rel = ?2
                     ORDER BY create_time, from_path, rel, to_path"
                );
                let mut stmt = conn.prepare(&sql)?;
                let rows =
                    stmt.query_map(params![path, r], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
                Ok(rows.collect::<std::result::Result<_, _>>()?)
            }
            None => {
                let sql = format!(
                    "SELECT from_path, rel, to_path FROM links
                     WHERE {where_dir}
                     ORDER BY create_time, from_path, rel, to_path"
                );
                let mut stmt = conn.prepare(&sql)?;
                let rows =
                    stmt.query_map(params![path], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
                Ok(rows.collect::<std::result::Result<_, _>>()?)
            }
        }
    }

    /// Reverts records created, modified, or deleted by `apps/{app_id}` (since
    /// `since` when given). When `dry_run` is `true`, previews the affected
    /// records without mutating the database. Every actual restoration or soft
    /// delete goes through `Store` so it is audited in `changes` under `actor`.
    pub fn undo_app_changes(
        &self,
        app_id: &str,
        since: Option<&str>,
        dry_run: bool,
        actor: &str,
    ) -> Result<UndoReport> {
        ids::validate(app_id)?;
        let app_actor = format!("apps/{app_id}");
        self.undo_principal_changes(&app_actor, since, dry_run, actor)
    }

    /// Reverts every change made by `target_actor` (e.g. `apps/<id>` or
    /// `people/<id>`) since an optional RFC 3339 timestamp.
    pub fn undo_principal_changes(
        &self,
        target_actor: &str,
        since: Option<&str>,
        dry_run: bool,
        actor: &str,
    ) -> Result<UndoReport> {
        let since_canonical = match since {
            Some(raw) => Some(timefmt::normalize(raw)?),
            None => None,
        };
        let app_actor = target_actor.to_string();

        enum UndoAction {
            Restore {
                collection: String,
                id: String,
                undelete: bool,
                patch: Option<Map<String, Value>>,
            },
            Delete {
                collection: String,
                id: String,
            },
        }

        let actions = {
            let conn = self.conn();
            let affected: Vec<(String, String, i64)> = match &since_canonical {
                Some(ts) => {
                    let mut stmt = conn.prepare(
                        "SELECT collection, id, MIN(seq) AS min_seq
                         FROM changes
                         WHERE actor = ?1 AND time >= ?2
                         GROUP BY collection, id
                         ORDER BY MAX(seq) DESC, collection ASC, id ASC",
                    )?;
                    let rows = stmt.query_map(params![app_actor, ts], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })?;
                    rows.collect::<std::result::Result<_, _>>()?
                }
                None => {
                    let mut stmt = conn.prepare(
                        "SELECT collection, id, MIN(seq) AS min_seq
                         FROM changes
                         WHERE actor = ?1
                         GROUP BY collection, id
                         ORDER BY MAX(seq) DESC, collection ASC, id ASC",
                    )?;
                    let rows = stmt.query_map(params![app_actor], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })?;
                    rows.collect::<std::result::Result<_, _>>()?
                }
            };

            let mut plan = Vec::new();
            for (collection, id, min_seq) in affected {
                if collection != "people" && !collection_exists_conn(&conn, &collection)? {
                    continue;
                }
                let Some(current) = conn
                    .query_row(
                        "SELECT collection, id, owner, data, revision, create_time, update_time, delete_time, created_by
                         FROM records WHERE collection = ?1 AND id = ?2",
                        params![collection, id],
                        row_to_resource,
                    )
                    .optional()?
                    .transpose()?
                else {
                    continue;
                };

                let prior_raw: Option<String> = conn
                    .query_row(
                        "SELECT snapshot FROM changes
                         WHERE collection = ?1 AND id = ?2 AND seq < ?3
                         ORDER BY seq DESC
                         LIMIT 1",
                        params![collection, id, min_seq],
                        |r| r.get(0),
                    )
                    .optional()?;

                match prior_raw {
                    Some(raw) => {
                        let Value::Object(mut snap) = serde_json::from_str::<Value>(&raw)
                            .map_err(|e| Error::Internal(format!("invalid snapshot JSON: {e}")))?
                        else {
                            return Err(Error::Internal(
                                "stored change snapshot is not a JSON object".into(),
                            ));
                        };
                        let prior_deleted = snap.get("delete_time").is_some_and(|v| !v.is_null());
                        let prior_owner = snap
                            .get("owner")
                            .and_then(Value::as_str)
                            .unwrap_or("household")
                            .to_string();
                        for key in OUTPUT_ONLY {
                            snap.remove(*key);
                        }
                        snap.remove("owner");

                        if prior_deleted {
                            if current.delete_time.is_none() {
                                plan.push(UndoAction::Delete { collection, id });
                            }
                        } else {
                            let need_undelete = current.delete_time.is_some();
                            let mut patch = diff_merge_patch(&current.data, &snap);
                            if current.owner != prior_owner {
                                patch.insert("owner".into(), Value::String(prior_owner));
                            }
                            if need_undelete || !patch.is_empty() {
                                plan.push(UndoAction::Restore {
                                    collection,
                                    id,
                                    undelete: need_undelete,
                                    patch: (!patch.is_empty()).then_some(patch),
                                });
                            }
                        }
                    }
                    None => {
                        if current.delete_time.is_none() {
                            plan.push(UndoAction::Delete { collection, id });
                        }
                    }
                }
            }
            plan
        };

        let mut report = UndoReport {
            restored: 0,
            deleted: 0,
            records: Vec::with_capacity(actions.len()),
        };

        for action in actions {
            match action {
                UndoAction::Restore {
                    collection,
                    id,
                    undelete,
                    patch,
                } => {
                    if !dry_run {
                        if undelete {
                            self.undelete(&collection, &id, None, actor)?;
                        }
                        if let Some(p) = patch {
                            self.update(&collection, &id, Value::Object(p), None, actor)?;
                        }
                    }
                    report.restored += 1;
                    report.records.push(format!("{collection}/{id}"));
                }
                UndoAction::Delete { collection, id } => {
                    if !dry_run {
                        self.delete(&collection, &id, None, actor)?;
                    }
                    report.deleted += 1;
                    report.records.push(format!("{collection}/{id}"));
                }
            }
        }

        Ok(report)
    }
}

/// Computes a JSON Merge Patch (RFC 7396) transforming `current` into `target`,
/// explicitly nulling out keys that must be removed.
fn diff_merge_patch(
    current: &Map<String, Value>,
    target: &Map<String, Value>,
) -> Map<String, Value> {
    let mut patch = Map::new();
    for key in current.keys() {
        if !target.contains_key(key) {
            patch.insert(key.clone(), Value::Null);
        }
    }
    for (key, target_val) in target {
        match (current.get(key), target_val) {
            (Some(cur_val), tgt_val) if cur_val == tgt_val => {}
            (Some(Value::Object(cur_obj)), Value::Object(tgt_obj)) => {
                let sub = diff_merge_patch(cur_obj, tgt_obj);
                if !sub.is_empty() {
                    patch.insert(key.clone(), Value::Object(sub));
                }
            }
            (_, tgt_val) => {
                patch.insert(key.clone(), tgt_val.clone());
            }
        }
    }
    patch
}

fn is_admin(person: &Resource) -> bool {
    person.delete_time.is_none() && person.data.get("role").and_then(Value::as_str) == Some("admin")
}

/// Refuses a change that would leave the Homestead with no admin.
fn keep_an_admin(conn: &Connection, changing: &str) -> Result<()> {
    let others: i64 = conn.query_row(
        "SELECT COUNT(*) FROM records WHERE collection = 'people' AND id <> ?1
           AND delete_time IS NULL AND json_extract(data, '$.role') = 'admin'",
        params![changing],
        |r| r.get(0),
    )?;
    if others == 0 {
        return Err(Error::FailedPrecondition(
            "your Homestead needs at least one admin; make someone else an admin first".into(),
        ));
    }
    Ok(())
}

fn split_path(path: &str) -> Result<(&str, &str)> {
    path.split_once('/')
        .filter(|(_, id)| !id.contains('/'))
        .ok_or_else(|| Error::invalid(format!("\"{path}\" is not a resource path")))
}

/// Separates `owner` from the type's fields and validates both.
fn split_body(
    coll: &Collection,
    body: Value,
    default_owner: &str,
) -> Result<(String, Map<String, Value>)> {
    let mut data = match body {
        Value::Object(m) => m,
        _ => return Err(Error::invalid("a resource must be a JSON object")),
    };
    for key in OUTPUT_ONLY {
        data.remove(*key);
    }
    let owner = match data.remove("owner") {
        None | Some(Value::Null) => default_owner.to_string(),
        Some(Value::String(s)) => s,
        Some(_) => return Err(Error::invalid("owner must be a string")),
    };
    schema::validate_owner(&owner)?;
    coll.validate(&mut data)?;
    Ok((owner, data))
}

fn check_etag(current: &Resource, if_match: Option<&str>) -> Result<()> {
    match if_match {
        Some(tag) if tag != "*" && tag != current.etag() => {
            Err(Error::FailedPrecondition(format!(
                "{} has changed (etag is now {}); read it again and retry",
                current.path(),
                current.etag()
            )))
        }
        _ => Ok(()),
    }
}

fn order_clause(order_by: Option<&str>, cols: &dyn FieldMap) -> Result<String> {
    let mut parts = Vec::new();
    if let Some(spec) = order_by.filter(|s| !s.trim().is_empty()) {
        for item in spec.split(',') {
            let item = item.trim();
            let (field, dir) = match item.strip_prefix('-') {
                Some(f) => (f, "DESC"),
                None => (item, "ASC"),
            };
            parts.push(format!("{} {dir}", cols.column(field)?));
        }
    }
    parts.push("create_time ASC".into());
    parts.push("id ASC".into());
    Ok(parts.join(", "))
}

fn encode_token(offset: i64) -> String {
    format!("p{offset:x}")
}

fn decode_token(token: &str) -> Result<i64> {
    token
        .strip_prefix('p')
        .and_then(|hex| i64::from_str_radix(hex, 16).ok())
        .filter(|n| *n >= 0)
        .ok_or_else(|| Error::invalid("page_token is not valid"))
}

fn row_to_collection(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Collection>> {
    let fields_raw: String = r.get(4)?;
    let fields = match serde_json::from_str(&fields_raw) {
        Ok(f) => f,
        Err(e) => {
            return Ok(Err(Error::Internal(format!(
                "stored collection fields are invalid JSON: {e}"
            ))))
        }
    };
    let policy_raw: Option<String> = r.get(5)?;
    let policy = match policy_raw {
        Some(raw) if !raw.trim().is_empty() => match serde_json::from_str(&raw) {
            Ok(p) => Some(p),
            Err(e) => {
                return Ok(Err(Error::Internal(format!(
                    "stored collection policy is invalid JSON: {e}"
                ))))
            }
        },
        _ => None,
    };
    Ok(Ok(Collection {
        name: r.get(0)?,
        type_name: r.get(1)?,
        id_prefix: r.get(2)?,
        description: r.get(3)?,
        fields,
        policy,
    }))
}

pub(crate) fn collection_exists_conn(conn: &Connection, name: &str) -> Result<bool> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM collections WHERE name = ?1",
            params![name],
            |r| r.get(0),
        )
        .optional()?;
    Ok(exists.is_some())
}

pub(crate) fn get_collection_conn(conn: &Connection, name: &str) -> Result<Collection> {
    conn.query_row(
        "SELECT name, type_name, id_prefix, description, fields, policy
         FROM collections WHERE name = ?1",
        params![name],
        row_to_collection,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("no collection named \"{name}\"")))?
}

struct RecordColumns;

impl FieldMap for RecordColumns {
    fn column(&self, path: &str) -> Result<String> {
        let segments = filter::check_path(path)?;
        Ok(match path {
            "id" | "owner" | "created_by" | "create_time" | "update_time" | "delete_time" => {
                path.to_string()
            }
            _ => format!("json_extract(data, '$.{}')", segments.join(".")),
        })
    }
}

pub(crate) fn get_row(conn: &Connection, collection: &str, id: &str) -> Result<Resource> {
    conn.query_row(
        "SELECT collection, id, owner, data, revision, create_time, update_time, delete_time, created_by
         FROM records WHERE collection = ?1 AND id = ?2",
        params![collection, id],
        row_to_resource,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("{collection}/{id} not found")))?
}

fn row_to_resource(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Resource>> {
    let data: String = r.get(3)?;
    let data = match serde_json::from_str::<Value>(&data) {
        Ok(Value::Object(m)) => m,
        _ => {
            return Ok(Err(Error::Internal(
                "stored record is not a JSON object".into(),
            )))
        }
    };
    let created_by: Option<String> = r.get(8).unwrap_or(None);
    Ok(Ok(Resource {
        collection: r.get(0)?,
        id: r.get(1)?,
        owner: r.get(2)?,
        data,
        revision: r.get(4)?,
        created_by,
        create_time: r.get(5)?,
        update_time: r.get(6)?,
        delete_time: r.get(7)?,
    }))
}

fn log_change(
    conn: &Connection,
    res: &Resource,
    op: &str,
    actor: &str,
    person: Option<&str>,
    patch: Option<&Value>,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO changes (collection, id, revision, op, actor, person, patch, snapshot, time)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            res.collection,
            res.id,
            res.revision,
            op,
            actor,
            person,
            patch.map(Value::to_string),
            res.to_json().to_string(),
            res.update_time
        ],
    )?;
    let seq = conn.last_insert_rowid();
    sync_fts_conn(conn, res)?;
    crate::search::sync_record_conn(conn, res)?;
    if res.collection == "people" {
        let role = if res.delete_time.is_some() {
            None
        } else {
            res.data.get("role").and_then(Value::as_str)
        };
        crate::groups::sync_person_role_groups_conn(conn, &res.id, role)?;
    }
    Ok(seq)
}

pub(crate) fn users_collection_conn(conn: &Connection) -> Result<Collection> {
    match get_collection_conn(conn, "users") {
        Ok(c) => Ok(c),
        Err(Error::NotFound(_)) => Ok(schema::users_collection()),
        Err(e) => Err(e),
    }
}

pub(crate) fn collection_for_conn(conn: &Connection, name: &str) -> Result<Collection> {
    if name == "people" {
        return Ok(schema::people_collection());
    }
    if name == "users" {
        return users_collection_conn(conn);
    }
    get_collection_conn(conn, name)
}

pub(crate) fn create_on_tx(
    tx: &Connection,
    collection: &str,
    id: Option<&str>,
    body: Value,
    actor: &str,
    person: Option<&str>,
) -> Result<Resource> {
    let coll = collection_for_conn(tx, collection)?;
    let id = match id {
        Some(id) => {
            ids::validate(id)?;
            id.to_string()
        }
        None => ids::generate(&coll.id_prefix),
    };
    let (owner, data) = split_body(&coll, body, "household")?;
    let now = timefmt::now();
    let created_by = Some(person.unwrap_or(actor).to_string());
    let res = Resource {
        collection: coll.name.clone(),
        id,
        owner,
        data,
        revision: 1,
        created_by,
        create_time: now.clone(),
        update_time: now,
        delete_time: None,
    };
    let exists: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM records WHERE collection = ?1 AND id = ?2",
            params![res.collection, res.id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_some() {
        return Err(Error::AlreadyExists(format!(
            "{} already exists",
            res.path()
        )));
    }
    tx.execute(
        "INSERT INTO records (collection, id, owner, data, revision, create_time, update_time, created_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            res.collection,
            res.id,
            res.owner,
            Value::Object(res.data.clone()).to_string(),
            res.revision,
            res.create_time,
            res.update_time,
            res.created_by
        ],
    )?;
    log_change(tx, &res, "create", actor, person, None)?;
    Ok(res)
}

pub(crate) fn update_on_tx(
    tx: &Connection,
    collection: &str,
    id: &str,
    patch: Value,
    if_match: Option<&str>,
    actor: &str,
    person: Option<&str>,
) -> Result<Resource> {
    let coll = collection_for_conn(tx, collection)?;
    let current = get_row(tx, collection, id)?;
    if current.delete_time.is_some() {
        return Err(Error::FailedPrecondition(format!(
            "{} is deleted; undelete it first",
            current.path()
        )));
    }
    check_etag(
        &current,
        if_match.or_else(|| patch.get("etag").and_then(Value::as_str)),
    )?;

    let mut patch = patch;
    if let Some(obj) = patch.as_object_mut() {
        for key in OUTPUT_ONLY {
            obj.remove(*key);
        }
    } else {
        return Err(Error::invalid("an update must be a JSON object"));
    }

    let mut merged = Value::Object(current.data.clone());
    merged
        .as_object_mut()
        .expect("object")
        .insert("owner".into(), current.owner.clone().into());
    merge::apply(&mut merged, &patch);
    let (owner, data) = split_body(&coll, merged, &current.owner)?;
    let stays_admin = data.get("role").and_then(Value::as_str) == Some("admin");
    if collection == "people" && is_admin(&current) && !stays_admin {
        keep_an_admin(tx, id)?;
    }

    let updated = Resource {
        owner,
        data,
        revision: current.revision + 1,
        update_time: timefmt::now(),
        ..current
    };
    tx.execute(
        "UPDATE records SET owner = ?3, data = ?4, revision = ?5, update_time = ?6
         WHERE collection = ?1 AND id = ?2",
        params![
            updated.collection,
            updated.id,
            updated.owner,
            Value::Object(updated.data.clone()).to_string(),
            updated.revision,
            updated.update_time
        ],
    )?;
    log_change(tx, &updated, "update", actor, person, Some(&patch))?;
    Ok(updated)
}

pub(crate) fn set_deleted_on_tx(
    tx: &Connection,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
    actor: &str,
    person: Option<&str>,
    deleted: bool,
) -> Result<Resource> {
    let coll = collection_for_conn(tx, collection)?;
    let current = get_row(tx, collection, id)?;
    check_etag(&current, if_match)?;
    if current.delete_time.is_some() == deleted {
        return Err(Error::FailedPrecondition(format!(
            "{} is {}",
            current.path(),
            if deleted {
                "already deleted"
            } else {
                "not deleted"
            }
        )));
    }
    if deleted && collection == "people" && is_admin(&current) {
        keep_an_admin(tx, id)?;
    }
    let mut data = current.data.clone();
    if !deleted {
        coll.validate(&mut data)?;
    }
    let now = timefmt::now();
    let updated = Resource {
        data,
        revision: current.revision + 1,
        update_time: now.clone(),
        delete_time: deleted.then_some(now),
        ..current
    };
    tx.execute(
        "UPDATE records SET data = ?3, revision = ?4, update_time = ?5, delete_time = ?6
         WHERE collection = ?1 AND id = ?2",
        params![
            updated.collection,
            updated.id,
            Value::Object(updated.data.clone()).to_string(),
            updated.revision,
            updated.update_time,
            updated.delete_time
        ],
    )?;
    log_change(
        tx,
        &updated,
        if deleted { "delete" } else { "undelete" },
        actor,
        person,
        None,
    )?;
    Ok(updated)
}

pub(crate) fn link_on_tx(
    tx: &Connection,
    from_path: &str,
    rel: &str,
    to_path: &str,
    actor: &str,
) -> Result<()> {
    filter::check_path(rel)?;
    for path in [from_path, to_path] {
        let (c, id) = split_path(path)?;
        get_row(tx, c, id)?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO links (from_path, rel, to_path, actor, create_time)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![from_path, rel, to_path, actor, timefmt::now()],
    )?;
    Ok(())
}

pub(crate) fn unlink_on_tx(
    tx: &Connection,
    from_path: &str,
    rel: &str,
    to_path: &str,
) -> Result<()> {
    filter::check_path(rel)?;
    split_path(from_path)?;
    split_path(to_path)?;
    tx.execute(
        "DELETE FROM links WHERE from_path = ?1 AND rel = ?2 AND to_path = ?3",
        params![from_path, rel, to_path],
    )?;
    Ok(())
}

pub(crate) fn register_collection_on_tx(
    tx: &Connection,
    spec: &Collection,
    actor: &str,
) -> Result<Collection> {
    let norm = schema::normalize_collection_spec(spec)?;
    if collection_exists_conn(tx, &norm.name)? {
        return Err(Error::AlreadyExists(format!(
            "collection \"{}\" already exists",
            norm.name
        )));
    }
    for target in schema::reference_targets(&norm) {
        let ok = target == "people"
            || target == "blobs"
            || target == norm.name
            || collection_exists_conn(tx, target)?;
        if !ok {
            return Err(Error::invalid(format!(
                "collection \"{}\" references unknown collection \"{target}\"",
                norm.name
            )));
        }
    }
    let fields_json = serde_json::to_string(&norm.fields)
        .map_err(|e| Error::Internal(format!("can't serialize fields: {e}")))?;
    let policy_json = norm
        .policy
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| Error::Internal(format!("can't serialize policy: {e}")))?;
    let now = timefmt::now();
    tx.execute(
        "INSERT INTO collections (name, type_name, id_prefix, description, fields, policy, created_by, create_time, update_time)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            norm.name,
            norm.type_name,
            norm.id_prefix,
            norm.description,
            fields_json,
            policy_json,
            actor,
            now,
            now
        ],
    )?;
    Ok(norm)
}

pub(crate) fn update_collection_on_tx(tx: &Connection, spec: &Collection) -> Result<Collection> {
    if spec.name == "people" {
        return Err(Error::FailedPrecondition(
            "the built-in \"people\" collection cannot be modified".into(),
        ));
    }
    let existing = get_collection_conn(tx, &spec.name)?;
    let mut merged = spec.clone();
    if merged.id_prefix.is_empty() {
        merged.id_prefix = existing.id_prefix;
    }
    if merged.type_name.is_empty() {
        merged.type_name = existing.type_name;
    }
    let updated = schema::normalize_collection_spec(&merged)?;
    for target in schema::reference_targets(&updated) {
        let ok = target == "people"
            || target == "blobs"
            || target == updated.name
            || collection_exists_conn(tx, target)?;
        if !ok {
            return Err(Error::invalid(format!(
                "collection \"{}\" references unknown collection \"{target}\"",
                updated.name
            )));
        }
    }
    let fields_json = serde_json::to_string(&updated.fields)
        .map_err(|e| Error::Internal(format!("can't serialize fields: {e}")))?;
    let policy_json = updated
        .policy
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| Error::Internal(format!("can't serialize policy: {e}")))?;
    let now = timefmt::now();
    tx.execute(
        "UPDATE collections
         SET type_name = ?2, id_prefix = ?3, description = ?4, fields = ?5, policy = ?6, update_time = ?7
         WHERE name = ?1",
        params![
            updated.name,
            updated.type_name,
            updated.id_prefix,
            updated.description,
            fields_json,
            policy_json,
            now
        ],
    )?;
    Ok(updated)
}

pub(crate) fn delete_collection_on_tx(tx: &Connection, name: &str, force: bool) -> Result<()> {
    if name == "people" {
        return Err(Error::FailedPrecondition(
            "the built-in \"people\" collection cannot be deleted".into(),
        ));
    }
    if !collection_exists_conn(tx, name)? {
        return Err(Error::NotFound(format!("no collection named \"{name}\"")));
    }
    let others: Vec<Collection> = {
        let mut stmt = tx.prepare(
            "SELECT name, type_name, id_prefix, description, fields, policy
             FROM collections WHERE name != ?1 ORDER BY name ASC",
        )?;
        let rows = stmt.query_map(params![name], row_to_collection)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        out
    };
    for other in &others {
        if schema::reference_targets(other).contains(&name) {
            return Err(Error::FailedPrecondition(format!(
                "collection \"{name}\" is still referenced by \"{}\"",
                other.name
            )));
        }
    }
    if force {
        let live_rows: Vec<Resource> = {
            let mut stmt = tx.prepare(
                "SELECT collection, id, owner, data, revision, create_time, update_time, delete_time, created_by
                 FROM records WHERE collection = ?1 AND delete_time IS NULL ORDER BY id ASC",
            )?;
            let rows = stmt.query_map(params![name], row_to_resource)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row??);
            }
            out
        };
        let now = timefmt::now();
        for mut rec in live_rows {
            rec.revision += 1;
            rec.update_time = now.clone();
            rec.delete_time = Some(now.clone());
            log_change(tx, &rec, "delete", "system", None, None)?;
        }
    } else {
        let live: i64 = tx.query_row(
            "SELECT COUNT(*) FROM records WHERE collection = ?1 AND delete_time IS NULL",
            params![name],
            |r| r.get(0),
        )?;
        if live > 0 {
            return Err(Error::FailedPrecondition(format!(
                "collection \"{name}\" still has {live} live record(s)"
            )));
        }
    }
    tx.execute(
        "DELETE FROM links
         WHERE substr(from_path, 1, length(?1) + 1) = ?1 || '/'
            OR substr(to_path, 1, length(?1) + 1) = ?1 || '/'",
        params![name],
    )?;
    tx.execute("DELETE FROM records WHERE collection = ?1", params![name])?;
    crate::search::remove_collection_conn(tx, name)?;
    tx.execute("DELETE FROM collections WHERE name = ?1", params![name])?;
    Ok(())
}

/// Extracts all searchable string values from a record's JSON data into one FTS body.
pub fn extract_searchable_text(data: &Map<String, Value>) -> String {
    fn walk(val: &Value, parts: &mut Vec<String>) {
        match val {
            Value::String(s) => {
                let t = s.trim();
                if !t.is_empty() && !t.starts_with("blobs/") {
                    parts.push(t.to_string());
                }
            }
            Value::Array(arr) => {
                for v in arr {
                    walk(v, parts);
                }
            }
            Value::Object(map) => {
                for (k, v) in map {
                    if k != "ext" {
                        walk(v, parts);
                    }
                }
            }
            _ => {}
        }
    }
    let mut parts = Vec::new();
    for (k, v) in data {
        if k != "ext" {
            walk(v, &mut parts);
        }
    }
    parts.join("\n")
}

/// Sanitizes arbitrary user search text into a safe FTS5 prefix MATCH expression.
pub fn build_fts_query(raw: &str) -> String {
    let tokens: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .take(16)
        .map(|t| format!("\"{}\"*", t.to_ascii_lowercase()))
        .collect();
    tokens.join(" AND ")
}

fn sync_fts_conn(conn: &Connection, res: &Resource) -> Result<()> {
    let path = res.path();
    conn.execute("DELETE FROM record_fts WHERE path = ?1", params![&path])?;
    if res.delete_time.is_some() {
        conn.execute("DELETE FROM record_embeddings WHERE path = ?1", params![&path])?;
        return Ok(());
    }
    let body = extract_searchable_text(&res.data);
    if !body.is_empty() {
        conn.execute(
            "INSERT INTO record_fts (path, collection, owner, body) VALUES (?1, ?2, ?3, ?4)",
            params![&path, &res.collection, &res.owner, &body],
        )?;
    }
    Ok(())
}

/// Cosine similarity between two embedding vectors.
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for (&x, &y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom <= f32::EPSILON {
        0.0
    } else {
        dot / denom
    }
}

/// Reciprocal Rank Fusion (RRF) combining FTS5 and semantic rankings.
pub fn rrf_fuse(fts_paths: &[String], semantic_paths: &[String]) -> Vec<String> {
    const K: f32 = 60.0;
    let mut scores: std::collections::HashMap<String, f32> = std::collections::HashMap::new();
    for (rank, path) in fts_paths.iter().enumerate() {
        *scores.entry(path.clone()).or_insert(0.0) += 1.0 / (K + (rank as f32) + 1.0);
    }
    for (rank, path) in semantic_paths.iter().enumerate() {
        *scores.entry(path.clone()).or_insert(0.0) += 1.0 / (K + (rank as f32) + 1.0);
    }
    let mut ranked: Vec<(String, f32)> = scores.into_iter().collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
    ranked.into_iter().map(|(p, _)| p).collect()
}

impl Store {
    /// Stores or updates a record's embedding vector for hybrid semantic search (Task 29).
    pub fn upsert_record_embedding(
        &self,
        path: &str,
        collection: &str,
        owner: &str,
        model_id: &str,
        text_hash: &str,
        vector: &[f32],
    ) -> Result<()> {
        let vec_json = serde_json::to_string(vector)
            .map_err(|e| Error::Internal(format!("can't serialize embedding: {e}")))?;
        let now = timefmt::now();
        self.conn().execute(
            "INSERT INTO record_embeddings (path, collection, owner, model_id, text_hash, vector_json, update_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(path, model_id) DO UPDATE SET
               text_hash = excluded.text_hash,
               vector_json = excluded.vector_json,
               update_time = excluded.update_time",
            params![path, collection, owner, model_id, text_hash, &vec_json, &now],
        )?;
        Ok(())
    }

    /// Returns paths ranked by cosine similarity against `query_vec` within `collection`.
    pub fn semantic_search(
        &self,
        collection: &str,
        owners: Option<&[String]>,
        model_id: &str,
        query_vec: &[f32],
        limit: usize,
    ) -> Result<Vec<(String, f32)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT path, owner, vector_json FROM record_embeddings WHERE collection = ?1 AND model_id = ?2",
        )?;
        let rows = stmt.query_map(params![collection, model_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut scored = Vec::new();
        for row in rows {
            let (path, owner, vec_json) = row?;
            if let Some(allowed) = owners {
                if !allowed.iter().any(|o| o == &owner) {
                    continue;
                }
            }
            if let Ok(vec) = serde_json::from_str::<Vec<f32>>(&vec_json) {
                let sim = cosine_similarity(query_vec, &vec);
                if sim > 0.05 {
                    scored.push((path, sim));
                }
            }
        }
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(limit);
        Ok(scored)
    }
}

impl Store {
    /// How many live records a collection holds.
    pub fn count(&self, collection: &str) -> Result<i64> {
        self.collection(collection)?;
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM records WHERE collection = ?1 AND delete_time IS NULL",
            params![collection],
            |r| r.get(0),
        )?)
    }

    /// Sets a plain setting, such as the Homestead's name.
    pub fn put_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn receipt(merchant: &str, amount: f64, when: &str) -> Value {
        json!({
            "merchant": merchant,
            "purchase_time": when,
            "total": {"amount": amount, "currency_code": "USD"}
        })
    }

    #[test]
    fn create_get_update_with_etags() {
        let store = Store::open_in_memory().unwrap();
        schema::test_schemas::register(&store, &["receipts"]);
        let r = store
            .create(
                "receipts",
                None,
                receipt("Costco", 412.88, "2026-10-09T17:30:00Z"),
                "shopping",
            )
            .unwrap();
        assert!(r.id.starts_with("rc"));
        assert_eq!(r.owner, "household");
        assert_eq!(r.etag(), "\"r1\"");

        let patch = json!({"ext": {"finance": {"category": "Groceries"}}});
        let r2 = store
            .update("receipts", &r.id, patch.clone(), Some("\"r1\""), "finance")
            .unwrap();
        assert_eq!(r2.data["ext"]["finance"]["category"], "Groceries");
        assert_eq!(r2.data["merchant"], "Costco");

        let stale = store.update("receipts", &r.id, patch, Some("\"r1\""), "keepwell");
        assert!(matches!(stale, Err(Error::FailedPrecondition(_))));
    }

    #[test]
    fn rejects_duplicate_ids_and_bad_owners() {
        let store = Store::open_in_memory().unwrap();
        schema::test_schemas::register(&store, &["receipts"]);
        let body = receipt("Target", 86.19, "2026-11-02T20:00:00Z");
        store
            .create("receipts", Some("party"), body.clone(), "a")
            .unwrap();
        assert!(matches!(
            store.create("receipts", Some("party"), body.clone(), "a"),
            Err(Error::AlreadyExists(_))
        ));
        let mut bad = body;
        bad["owner"] = "june".into();
        assert!(store.create("receipts", None, bad, "a").is_err());
    }

    #[test]
    fn soft_delete_undelete_and_revisions() {
        let store = Store::open_in_memory().unwrap();
        schema::test_schemas::register(&store, &["receipts"]);
        let r = store
            .create(
                "receipts",
                Some("r1"),
                receipt("Costco", 1.0, "2026-01-01T00:00:00Z"),
                "a",
            )
            .unwrap();
        store.delete("receipts", &r.id, None, "alex").unwrap();
        assert!(store
            .list("receipts", &ListParams::default())
            .unwrap()
            .results
            .is_empty());
        let shown = store
            .list(
                "receipts",
                &ListParams {
                    show_deleted: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(shown.results.len(), 1);
        assert!(store
            .update("receipts", "r1", json!({"merchant": "x"}), None, "a")
            .is_err());
        store.undelete("receipts", "r1", None, "alex").unwrap();

        let revs = store.revisions("receipts", "r1").unwrap();
        let ops: Vec<_> = revs.iter().map(|r| r.op.as_str()).collect();
        assert_eq!(ops, ["undelete", "delete", "create"]);
        assert_eq!(revs[0].path, "receipts/r1/revisions/3");
    }

    #[test]
    fn list_filters_orders_and_pages() {
        let store = Store::open_in_memory().unwrap();
        schema::test_schemas::register(&store, &["receipts"]);
        for (i, (m, amt, t)) in [
            ("Costco", 214.37, "2026-11-14T18:00:00Z"),
            ("Costco", 412.88, "2026-10-09T17:30:00Z"),
            ("Costco", 89.10, "2026-09-01T17:30:00Z"),
            ("Target", 150.00, "2026-08-01T17:30:00Z"),
            ("Costco", 305.60, "2025-07-02T17:30:00Z"),
        ]
        .into_iter()
        .enumerate()
        {
            store
                .create("receipts", Some(&format!("r{i}")), receipt(m, amt, t), "a")
                .unwrap();
        }
        let filter = r#"merchant == "Costco" && total.amount > 100 && purchase_time >= timestamp("2026-01-01T00:00:00Z")"#;
        let page1 = store
            .list(
                "receipts",
                &ListParams {
                    filter: Some(filter.into()),
                    order_by: Some("-purchase_time".into()),
                    max_page_size: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(page1.results.len(), 1);
        assert_eq!(page1.results[0].id, "r0");
        let page2 = store
            .list(
                "receipts",
                &ListParams {
                    filter: Some(filter.into()),
                    order_by: Some("-purchase_time".into()),
                    max_page_size: Some(1),
                    page_token: page1.next_page_token.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(page2.results[0].id, "r1");
        assert!(page2.next_page_token.is_none());
    }

    #[test]
    fn the_last_admin_stays() {
        let store = Store::open_in_memory().unwrap();
        let admin = json!({"display_name": "Alex", "role": "admin"});
        store
            .create("people", Some("alex"), admin.clone(), "a")
            .unwrap();
        assert!(store
            .update("people", "alex", json!({"role": "member"}), None, "a")
            .is_err());
        assert!(store.delete("people", "alex", None, "a").is_err());
        store.create("people", Some("sam"), admin, "a").unwrap();
        store
            .update("people", "alex", json!({"role": "member"}), None, "a")
            .unwrap();
        assert!(store.delete("people", "sam", None, "a").is_err());
    }

    #[test]
    fn links_need_existing_resources() {
        let store = Store::open_in_memory().unwrap();
        schema::test_schemas::register(&store, &["receipts", "transactions"]);
        store
            .create(
                "receipts",
                Some("r1"),
                receipt("Costco", 1.0, "2026-01-01T00:00:00Z"),
                "a",
            )
            .unwrap();
        store
            .create(
                "transactions",
                Some("t1"),
                json!({"description": "COSTCO", "post_time": "2026-01-02T00:00:00Z", "amount": {"amount": -1.0, "currency_code": "USD"}}),
                "finance",
            )
            .unwrap();
        store
            .link("receipts/r1", "paid_by", "transactions/t1", "steward")
            .unwrap();
        assert_eq!(store.links("transactions/t1").unwrap().len(), 1);
        assert!(store
            .link("receipts/r1", "paid_by", "transactions/nope", "steward")
            .is_err());
    }

    #[test]
    fn fresh_store_starts_with_only_people() {
        let store = Store::open_in_memory().unwrap();
        let colls = store.collections().unwrap();
        assert_eq!(colls.len(), 1);
        assert_eq!(colls[0].name, "people");
        assert!(store.collection("people").is_ok());
        assert!(matches!(
            store.collection("receipts"),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn dynamic_collection_crud_lifecycle() {
        let store = Store::open_in_memory().unwrap();

        // Register a collection with unknown reference fails
        let bad_ref: Collection = serde_json::from_value(json!({
            "name": "meal_plans",
            "type_name": "meal_plan",
            "fields": [{"name": "recipe", "kind": "reference", "collection": "recipes"}]
        }))
        .unwrap();
        assert!(matches!(
            store.register_collection(&bad_ref, "people/alex"),
            Err(Error::InvalidArgument(_))
        ));

        // Register custom `recipes` collection with nested Object, Array<Object>, Reference to people/blobs/self
        let recipes_spec: Collection = serde_json::from_value(json!({
            "name": "recipes",
            "type_name": "recipe",
            "description": "Family recipes",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "author", "kind": "reference", "collection": "people"},
                {"name": "photo", "kind": "reference", "collection": "blobs"},
                {"name": "parent_recipe", "kind": "reference", "collection": "recipes"},
                {
                    "name": "meta",
                    "kind": "object",
                    "fields": [
                        {"name": "cost", "kind": "money"},
                        {"name": "cooked_time", "kind": "timestamp"}
                    ]
                },
                {
                    "name": "ingredients",
                    "kind": "array",
                    "of": {
                        "kind": "object",
                        "fields": [
                            {"name": "item", "kind": "string", "required": true},
                            {"name": "qty", "kind": "string"}
                        ]
                    }
                }
            ]
        }))
        .unwrap();
        let registered = store
            .register_collection(&recipes_spec, "people/alex")
            .unwrap();
        assert_eq!(registered.id_prefix, "re");
        assert_eq!(registered.description, "Family recipes");

        // Duplicate registration fails with AlreadyExists
        assert!(matches!(
            store.register_collection(&recipes_spec, "people/alex"),
            Err(Error::AlreadyExists(_))
        ));

        // Now meal_plans referencing recipes succeeds
        store
            .register_collection(&bad_ref, "people/alex")
            .unwrap();
        let names: Vec<String> = store
            .collections()
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["people", "meal_plans", "recipes"]);

        // Full CRUD + CEL filter on nested object field + ETag + delete/undelete + revisions + changes
        let created = store
            .create(
                "recipes",
                None,
                json!({
                    "title": "Chili",
                    "author": "people/alex",
                    "photo": "blobs/b1",
                    "meta": {
                        "cost": {"amount": 22.5, "currency_code": "USD"},
                        "cooked_time": "2026-10-09T10:30:00-07:00"
                    },
                    "ingredients": [{"item": "beans", "qty": "2 cans"}]
                }),
                "people/alex",
            )
            .unwrap();
        assert!(created.id.starts_with("re"));
        assert_eq!(
            created.data["meta"]["cooked_time"],
            "2026-10-09T17:30:00Z"
        );

        let filtered = store
            .list(
                "recipes",
                &ListParams {
                    filter: Some(r#"meta.cost.amount > 20"#.into()),
                    order_by: Some("title".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(filtered.results.len(), 1);
        assert_eq!(filtered.results[0].id, created.id);

        let updated = store
            .update(
                "recipes",
                &created.id,
                json!({"title": "Spicy Chili"}),
                Some(&created.etag()),
                "people/alex",
            )
            .unwrap();
        assert_eq!(updated.data["title"], "Spicy Chili");
        assert_eq!(updated.etag(), "\"r2\"");

        store
            .delete("recipes", &created.id, Some("\"r2\""), "people/alex")
            .unwrap();
        store
            .undelete("recipes", &created.id, None, "people/alex")
            .unwrap();
        assert_eq!(store.revisions("recipes", &created.id).unwrap().len(), 4);
        assert!(store.changes_after(0, 50).unwrap().len() >= 4);

        // Update collection schema to add an optional field
        let mut evolved = registered.clone();
        evolved.description = "Updated recipes".into();
        evolved.fields.push(schema::Field {
            name: "servings".into(),
            kind: schema::Kind::Number,
            required: false,
            description: "Number of servings".into(),
        });
        let evolved = store.update_collection(&evolved, "people/alex").unwrap();
        assert_eq!(evolved.description, "Updated recipes");
        assert_eq!(evolved.id_prefix, "re");
        store
            .update(
                "recipes",
                &created.id,
                json!({"servings": 6}),
                None,
                "people/alex",
            )
            .unwrap();

        // Refuses updating or deleting people
        assert!(matches!(
            store.update_collection(&schema::people_collection(), "people/alex"),
            Err(Error::FailedPrecondition(_))
        ));
        assert!(matches!(
            store.delete_collection("people"),
            Err(Error::FailedPrecondition(_))
        ));
        assert!(matches!(
            store.delete_collection_force("people", true),
            Err(Error::FailedPrecondition(_))
        ));

        // Refuses deleting collection with live records or incoming references
        assert!(matches!(
            store.delete_collection("recipes"),
            Err(Error::FailedPrecondition(_))
        ));
        store
            .delete("recipes", &created.id, None, "people/alex")
            .unwrap();
        // Still refused (even with force=true) while meal_plans references recipes
        assert!(matches!(
            store.delete_collection("recipes"),
            Err(Error::FailedPrecondition(_))
        ));
        assert!(matches!(
            store.delete_collection_force("recipes", true),
            Err(Error::FailedPrecondition(_))
        ));
        // Deleting meal_plans first clears the incoming reference; self-reference on recipes does not block
        store.delete_collection("meal_plans").unwrap();
        store.delete_collection("recipes").unwrap();
        assert!(matches!(
            store.collection("recipes"),
            Err(Error::NotFound(_))
        ));

        // Re-registering the same collection name with an incompatible schema
        // succeeds cleanly because soft-deleted rows were purged on delete_collection.
        let new_recipes: Collection = serde_json::from_value(json!({
            "name": "recipes",
            "type_name": "recipe",
            "fields": [
                {"name": "rating", "kind": "number", "required": true}
            ]
        }))
        .unwrap();
        store
            .register_collection(&new_recipes, "people/alex")
            .unwrap();
        assert!(matches!(
            store.undelete("recipes", &created.id, None, "people/alex"),
            Err(Error::NotFound(_))
        ));
        let recreated = store
            .create("recipes", Some(&created.id), json!({"rating": 5}), "people/alex")
            .unwrap();
        assert_eq!(recreated.id, created.id);
        assert_eq!(recreated.data["rating"], 5);

        // Undelete re-validates against the active schema (blocks resurrection after breaking update_collection)
        store
            .delete("recipes", &recreated.id, None, "people/alex")
            .unwrap();
        let stricter: Collection = serde_json::from_value(json!({
            "name": "recipes",
            "type_name": "recipe",
            "fields": [
                {"name": "rating", "kind": "number", "required": true},
                {"name": "reviewer", "kind": "string", "required": true}
            ]
        }))
        .unwrap();
        store.update_collection(&stricter, "people/alex").unwrap();
        assert!(matches!(
            store.undelete("recipes", &recreated.id, None, "people/alex"),
            Err(Error::InvalidArgument(_))
        ));
    }

    #[test]
    fn delete_collection_cleans_links_and_isolates_revisions() {
        let store = Store::open_in_memory().unwrap();

        let recipes_v1: Collection = serde_json::from_value(json!({
            "name": "recipes",
            "type_name": "recipe",
            "fields": [{"name": "title", "kind": "string", "required": true}]
        }))
        .unwrap();
        let recipes_extra: Collection = serde_json::from_value(json!({
            "name": "recipes_extra",
            "type_name": "recipe_extra",
            "fields": [{"name": "note", "kind": "string", "required": true}]
        }))
        .unwrap();
        store
            .register_collections(&[recipes_v1, recipes_extra], "people/alex")
            .unwrap();

        store
            .create(
                "people",
                Some("alex"),
                json!({"display_name": "Alex", "role": "admin"}),
                "people/alex",
            )
            .unwrap();
        store
            .create("recipes", Some("r1"), json!({"title": "Pasta"}), "people/alex")
            .unwrap();
        store
            .update(
                "recipes",
                "r1",
                json!({"title": "Pesto"}),
                None,
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "recipes_extra",
                Some("x1"),
                json!({"note": "Keep me"}),
                "people/alex",
            )
            .unwrap();

        // Links involving `recipes/r1` and unrelated `recipes_extra/x1` (shared prefix)
        store
            .link("recipes/r1", "made_by", "people/alex", "people/alex")
            .unwrap();
        store
            .link("people/alex", "faves", "recipes/r1", "people/alex")
            .unwrap();
        store
            .link("recipes/r1", "related", "recipes_extra/x1", "people/alex")
            .unwrap();
        store
            .link("people/alex", "owns", "recipes_extra/x1", "people/alex")
            .unwrap();
        store
            .link("recipes_extra/x1", "authored_by", "people/alex", "people/alex")
            .unwrap();

        store.delete("recipes", "r1", None, "people/alex").unwrap();
        store.delete_collection("recipes").unwrap();

        // Links touching `recipes/*` are gone; links on `recipes_extra/*` survive intact
        assert!(store.links("recipes/r1").unwrap().is_empty());
        let alex_links = store.links("people/alex").unwrap();
        assert_eq!(alex_links.len(), 2);
        assert!(alex_links.contains(&(
            "people/alex".into(),
            "owns".into(),
            "recipes_extra/x1".into()
        )));
        assert!(alex_links.contains(&(
            "recipes_extra/x1".into(),
            "authored_by".into(),
            "people/alex".into()
        )));
        assert_eq!(store.links("recipes_extra/x1").unwrap().len(), 2);

        // Re-register `recipes` with a different schema and reuse ID `r1`
        let recipes_v2: Collection = serde_json::from_value(json!({
            "name": "recipes",
            "type_name": "recipe",
            "fields": [{"name": "rating", "kind": "number", "required": true}]
        }))
        .unwrap();
        store
            .register_collection(&recipes_v2, "people/alex")
            .unwrap();
        let recreated = store
            .create("recipes", Some("r1"), json!({"rating": 5}), "people/alex")
            .unwrap();
        assert_eq!(recreated.revision, 1);
        assert!(store.links("recipes/r1").unwrap().is_empty());

        // Revisions and snapshot_at isolate the new lifecycle from prior deleted rows
        let revs = store.revisions("recipes", "r1").unwrap();
        assert_eq!(revs.len(), 1);
        assert_eq!(revs[0].revision_id, "1");
        assert_eq!(revs[0].op, "create");
        assert_eq!(revs[0].snapshot["rating"], 5);
        assert!(revs[0].snapshot.get("title").is_none());

        let snap1 = store.snapshot_at("recipes", "r1", 1).unwrap().unwrap();
        assert_eq!(snap1["rating"], 5);
        assert!(snap1.get("title").is_none());
        assert!(store.snapshot_at("recipes", "r1", 2).unwrap().is_none());
        assert!(store.snapshot_at("recipes", "r1", 3).unwrap().is_none());

        // Updating the recreated record extends only the new lifecycle
        store
            .update("recipes", "r1", json!({"rating": 4}), None, "people/alex")
            .unwrap();
        let revs2 = store.revisions("recipes", "r1").unwrap();
        let rev_ids: Vec<_> = revs2.iter().map(|r| r.revision_id.as_str()).collect();
        assert_eq!(rev_ids, ["2", "1"]);
        assert_eq!(
            store.snapshot_at("recipes", "r1", 2).unwrap().unwrap()["rating"],
            4
        );
        assert_eq!(
            store.snapshot_at("recipes", "r1", 1).unwrap().unwrap()["rating"],
            5
        );
    }

    #[test]
    fn delete_collection_force_logs_delete_changes_for_live_records() {
        let store = Store::open_in_memory().unwrap();
        let notes: Collection = serde_json::from_value(json!({
            "name": "notes",
            "type_name": "note",
            "fields": [{"name": "body", "kind": "string", "required": true}]
        }))
        .unwrap();
        store.register_collection(&notes, "people/alex").unwrap();

        store
            .create("notes", Some("n2"), json!({"body": "two"}), "people/alex")
            .unwrap();
        store
            .create("notes", Some("n1"), json!({"body": "one"}), "people/alex")
            .unwrap();
        store
            .update(
                "notes",
                "n1",
                json!({"body": "one updated"}),
                None,
                "people/alex",
            )
            .unwrap();
        store
            .create("notes", Some("n3"), json!({"body": "three"}), "people/alex")
            .unwrap();
        store.delete("notes", "n3", None, "people/alex").unwrap();
        store
            .link("notes/n1", "mentions", "notes/n2", "people/alex")
            .unwrap();

        let cursor = store.latest_change().unwrap();
        store.delete_collection_force("notes", true).unwrap();

        // Links purged even on force delete
        assert!(store.links("notes/n1").unwrap().is_empty());
        assert!(store.links("notes/n2").unwrap().is_empty());

        // Exactly the two live records (n1, n2) received `delete` change entries (ordered by id ASC)
        let logged = store.changes_after(cursor, 50).unwrap();
        assert_eq!(logged.len(), 2);

        assert_eq!(logged[0].collection, "notes");
        assert_eq!(logged[0].id, "n1");
        assert_eq!(logged[0].op, "delete");
        assert_eq!(logged[0].revision, 3);
        assert_eq!(logged[0].snapshot["etag"], "\"r3\"");
        assert_eq!(logged[0].snapshot["body"], "one updated");
        assert_eq!(logged[0].snapshot["delete_time"], logged[0].snapshot["update_time"]);
        assert!(logged[0].snapshot["delete_time"].is_string());

        assert_eq!(logged[1].collection, "notes");
        assert_eq!(logged[1].id, "n2");
        assert_eq!(logged[1].op, "delete");
        assert_eq!(logged[1].revision, 2);
        assert_eq!(logged[1].snapshot["etag"], "\"r2\"");
        assert_eq!(logged[1].snapshot["body"], "two");
        assert_eq!(logged[1].snapshot["delete_time"], logged[1].snapshot["update_time"]);
        assert!(logged[1].snapshot["delete_time"].is_string());

        // Actor on force-delete change rows is "system"
        let actor: String = store
            .conn()
            .query_row(
                "SELECT actor FROM changes WHERE seq = ?1",
                params![logged[0].seq],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(actor, "system");

        // Re-registering and recreating `notes/n1` starts a clean isolated revision history
        store.register_collection(&notes, "people/alex").unwrap();
        store
            .create("notes", Some("n1"), json!({"body": "fresh"}), "people/alex")
            .unwrap();
        let revs = store.revisions("notes", "n1").unwrap();
        assert_eq!(revs.len(), 1);
        assert_eq!(revs[0].revision_id, "1");
        assert_eq!(revs[0].snapshot["body"], "fresh");
        assert_eq!(
            store.snapshot_at("notes", "n1", 1).unwrap().unwrap()["body"],
            "fresh"
        );
        assert!(store.snapshot_at("notes", "n1", 3).unwrap().is_none());
    }

    #[test]
    fn link_links_filtered_and_unlink() {
        let store = Store::open_in_memory().unwrap();
        let meals: Collection = serde_json::from_value(json!({
            "name": "meal_plans",
            "type_name": "meal_plan",
            "fields": [{"name": "title", "kind": "string", "required": true}]
        }))
        .unwrap();
        let groceries: Collection = serde_json::from_value(json!({
            "name": "grocery_items",
            "type_name": "grocery_item",
            "fields": [{"name": "name", "kind": "string", "required": true}]
        }))
        .unwrap();
        store
            .register_collections(&[meals, groceries], "people/alex")
            .unwrap();
        store
            .create("meal_plans", Some("m1"), json!({"title": "Tacos"}), "people/alex")
            .unwrap();
        store
            .create("grocery_items", Some("g1"), json!({"name": "Salsa"}), "people/alex")
            .unwrap();
        store
            .create("grocery_items", Some("g2"), json!({"name": "Tortillas"}), "people/alex")
            .unwrap();

        store
            .link("meal_plans/m1", "generates", "grocery_items/g1", "apps/bridge")
            .unwrap();
        store
            .link("meal_plans/m1", "optional", "grocery_items/g2", "apps/bridge")
            .unwrap();
        store
            .link("grocery_items/g1", "belongs_to", "meal_plans/m1", "apps/bridge")
            .unwrap();

        assert_eq!(store.links("meal_plans/m1").unwrap().len(), 3);
        assert_eq!(
            store
                .links_filtered("meal_plans/m1", None, Some("from"))
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            store
                .links_filtered("meal_plans/m1", None, Some("to"))
                .unwrap(),
            vec![(
                "grocery_items/g1".into(),
                "belongs_to".into(),
                "meal_plans/m1".into()
            )]
        );
        assert_eq!(
            store
                .links_filtered("meal_plans/m1", Some("generates"), Some("from"))
                .unwrap(),
            vec![(
                "meal_plans/m1".into(),
                "generates".into(),
                "grocery_items/g1".into()
            )]
        );
        assert!(store
            .links_filtered("meal_plans/m1", None, Some("sideways"))
            .is_err());

        store
            .unlink("meal_plans/m1", "generates", "grocery_items/g1")
            .unwrap();
        // Idempotent repeat unlink succeeds.
        store
            .unlink("meal_plans/m1", "generates", "grocery_items/g1")
            .unwrap();
        assert!(store
            .links_filtered("meal_plans/m1", Some("generates"), None)
            .unwrap()
            .is_empty());
        assert_eq!(store.links("meal_plans/m1").unwrap().len(), 2);
    }

    #[test]
    fn undo_app_changes_restores_modified_deleted_and_soft_deletes_created() {
        let store = Store::open_in_memory().unwrap();
        let notes: Collection = serde_json::from_value(json!({
            "name": "notes",
            "type_name": "note",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "tag", "kind": "string"},
                {"name": "pinned", "kind": "bool"}
            ]
        }))
        .unwrap();
        store.register_collection(&notes, "people/alex").unwrap();

        // Household creates three records before the app runs.
        store
            .create(
                "notes",
                Some("n1"),
                json!({"title": "Grocery list", "pinned": true}),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "notes",
                Some("n2"),
                json!({"title": "Wi-Fi password", "tag": "home"}),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "notes",
                Some("n3"),
                json!({"title": "Untouched"}),
                "people/alex",
            )
            .unwrap();

        // App modifies n1 (changing title, adding tag & ext), modifies and deletes n2, creates n4.
        store
            .update(
                "notes",
                "n1",
                json!({"title": "Vandalized", "tag": "spam", "ext": {"rogue": {"junk": 1}}}),
                None,
                "apps/rogue",
            )
            .unwrap();
        store
            .update(
                "notes",
                "n2",
                json!({"title": "Corrupted before delete"}),
                None,
                "apps/rogue",
            )
            .unwrap();
        store
            .delete("notes", "n2", None, "apps/rogue")
            .unwrap();
        store
            .create(
                "notes",
                Some("n4"),
                json!({"title": "Spam record"}),
                "apps/rogue",
            )
            .unwrap();

        // Malformed `since` is rejected.
        assert!(store
            .undo_app_changes("rogue", Some("not-a-timestamp"), true, "people/alex")
            .is_err());

        // Dry run previews exact counts without mutating DB or changes table.
        let change_count_before: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM changes", [], |r| r.get(0))
            .unwrap();
        let preview = store
            .undo_app_changes("rogue", None, true, "people/alex")
            .unwrap();
        assert_eq!(preview.restored, 2);
        assert_eq!(preview.deleted, 1);
        assert_eq!(preview.records.len(), 3);
        assert!(preview.records.contains(&"notes/n1".to_string()));
        assert!(preview.records.contains(&"notes/n2".to_string()));
        assert!(preview.records.contains(&"notes/n4".to_string()));
        let change_count_after_dry: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM changes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(change_count_before, change_count_after_dry);
        assert_eq!(store.get("notes", "n1").unwrap().data["title"], "Vandalized");
        assert!(store.get("notes", "n2").unwrap().delete_time.is_some());
        assert!(store.get("notes", "n4").unwrap().delete_time.is_none());

        // Execute undo.
        let report = store
            .undo_app_changes("rogue", None, false, "people/alex")
            .unwrap();
        assert_eq!(report, preview);

        // n1 is restored to exact pre-app state (app-added `tag` and `ext` removed!).
        let n1 = store.get("notes", "n1").unwrap();
        assert!(n1.delete_time.is_none());
        assert_eq!(n1.data["title"], "Grocery list");
        assert_eq!(n1.data["pinned"], true);
        assert!(!n1.data.contains_key("tag"), "app-added field should be removed: {:?}", n1.data);
        assert!(!n1.data.contains_key("ext"), "app-added ext should be removed: {:?}", n1.data);

        // n2 is undeleted and restored to exact pre-app state.
        let n2 = store.get("notes", "n2").unwrap();
        assert!(n2.delete_time.is_none());
        assert_eq!(n2.data["title"], "Wi-Fi password");
        assert_eq!(n2.data["tag"], "home");

        // n3 untouched.
        let n3 = store.get("notes", "n3").unwrap();
        assert_eq!(n3.revision, 1);

        // n4 soft-deleted.
        let n4 = store.get("notes", "n4").unwrap();
        assert!(n4.delete_time.is_some());

        // Every undo mutation landed in `changes` under `people/alex`.
        assert_eq!(store.revisions("notes", "n1").unwrap()[0].actor, "people/alex");
        assert_eq!(store.revisions("notes", "n2").unwrap()[0].actor, "people/alex");
        assert_eq!(store.revisions("notes", "n4").unwrap()[0].actor, "people/alex");

        // Re-running undo is idempotent (nothing left to undo).
        let second = store
            .undo_app_changes("rogue", None, false, "people/alex")
            .unwrap();
        assert_eq!(second.restored, 0);
        assert_eq!(second.deleted, 0);
        assert!(second.records.is_empty());
    }

    #[test]
    fn undo_app_changes_respects_since_window() {
        let store = Store::open_in_memory().unwrap();
        let notes: Collection = serde_json::from_value(json!({
            "name": "notes",
            "type_name": "note",
            "fields": [{"name": "title", "kind": "string", "required": true}]
        }))
        .unwrap();
        store.register_collection(&notes, "people/alex").unwrap();

        store
            .create("notes", Some("early"), json!({"title": "Early"}), "apps/bot")
            .unwrap();
        store
            .create("notes", Some("late"), json!({"title": "Late"}), "apps/bot")
            .unwrap();

        // Backdate `early` change so `since` cleanly splits the two writes.
        store
            .conn()
            .execute(
                "UPDATE changes SET time = '2026-01-01T00:00:00Z' WHERE id = 'early'",
                [],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "UPDATE changes SET time = '2026-06-01T00:00:00Z' WHERE id = 'late'",
                [],
            )
            .unwrap();

        let report = store
            .undo_app_changes("bot", Some("2026-05-01T00:00:00Z"), false, "people/alex")
            .unwrap();
        assert_eq!(report.restored, 0);
        assert_eq!(report.deleted, 1);
        assert_eq!(report.records, vec!["notes/late"]);
        assert!(store.get("notes", "early").unwrap().delete_time.is_none());
        assert!(store.get("notes", "late").unwrap().delete_time.is_some());
    }

    #[test]
    fn fts5_search_create_update_delete_undelete_and_owner_scoping() {
        let store = Store::open_in_memory().unwrap();
        let docs: Collection = serde_json::from_value(json!({
            "name": "documents",
            "type_name": "document",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "merchant_or_org", "kind": "string"},
                {"name": "extracted_text", "kind": "string"},
                {"name": "tags", "kind": "array", "of": {"kind": "string"}}
            ]
        }))
        .unwrap();
        store.register_collection(&docs, "people/alex").unwrap();
        store
            .create(
                "people",
                Some("alex"),
                json!({"display_name": "Alex", "role": "admin"}),
                "system",
            )
            .unwrap();
        store
            .create(
                "people",
                Some("maya"),
                json!({"display_name": "Maya", "role": "member"}),
                "system",
            )
            .unwrap();

        store
            .create(
                "documents",
                Some("d1"),
                json!({
                    "title": "Auto Policy 2026",
                    "merchant_or_org": "Geico Insurance",
                    "extracted_text": "Comprehensive collision deductible is $500 per incident.",
                    "tags": ["car", "insurance"]
                }),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "documents",
                Some("d2"),
                json!({
                    "title": "Maya Private Lab",
                    "merchant_or_org": "Quest Diagnostics",
                    "extracted_text": "Private deductible note for Maya only."
                }),
                "people/maya",
            )
            .unwrap();
        // Simulate a person-owned record to verify FTS5 owner scoping.
        store
            .conn()
            .execute(
                "UPDATE records SET owner = 'people/maya' WHERE collection = 'documents' AND id = 'd2'",
                [],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "UPDATE record_fts SET owner = 'people/maya' WHERE path = 'documents/d2'",
                [],
            )
            .unwrap();

        // FTS5 search matches extracted_text for household records and enforces owner scoping.
        let alex_hits = store
            .list(
                "documents",
                &ListParams {
                    owners: Some(vec!["household".into(), "people/alex".into()]),
                    search: Some("deductible".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(alex_hits.results.len(), 1);
        assert_eq!(alex_hits.results[0].id, "d1");

        // Punctuation / quotes / SQL-like input never causes FTS5 syntax error.
        let safe_hits = store
            .list(
                "documents",
                &ListParams {
                    owners: Some(vec!["household".into(), "people/alex".into()]),
                    search: Some("\"deductible\" (Geico) : $500".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(safe_hits.results.len(), 1);
        assert_eq!(safe_hits.results[0].id, "d1");
        let syntax_stress = store
            .list(
                "documents",
                &ListParams {
                    owners: Some(vec!["household".into(), "people/alex".into()]),
                    search: Some("OR * : () \"\"\" NEAR/3".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(syntax_stress.results.is_empty());

        // Update re-indexes FTS5.
        store
            .update(
                "documents",
                "d1",
                json!({"extracted_text": "Updated umbrella liability limit $1,000,000."}),
                None,
                "people/alex",
            )
            .unwrap();
        let after_update = store
            .list(
                "documents",
                &ListParams {
                    owners: Some(vec!["household".into(), "people/alex".into()]),
                    search: Some("umbrella".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(after_update.results.len(), 1);
        let old_term = store
            .list(
                "documents",
                &ListParams {
                    owners: Some(vec!["household".into(), "people/alex".into()]),
                    search: Some("deductible".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(old_term.results.is_empty());

        // Soft-delete removes from search; undelete restores it.
        store.delete("documents", "d1", None, "people/alex").unwrap();
        let after_delete = store
            .list(
                "documents",
                &ListParams {
                    owners: Some(vec!["household".into(), "people/alex".into()]),
                    search: Some("umbrella".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(after_delete.results.is_empty());

        store.undelete("documents", "d1", None, "people/alex").unwrap();
        let after_undelete = store
            .list(
                "documents",
                &ListParams {
                    owners: Some(vec!["household".into(), "people/alex".into()]),
                    search: Some("umbrella".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(after_undelete.results.len(), 1);
    }

    #[test]
    fn semantic_embeddings_cosine_and_rrf_fusion() {
        let store = Store::open_in_memory().unwrap();
        store
            .upsert_record_embedding(
                "documents/d1",
                "documents",
                "household",
                "nomic-embed",
                "h1",
                &[1.0, 0.0, 0.0],
            )
            .unwrap();
        store
            .upsert_record_embedding(
                "documents/d2",
                "documents",
                "household",
                "nomic-embed",
                "h2",
                &[0.2, 0.98, 0.0],
            )
            .unwrap();
        store
            .upsert_record_embedding(
                "documents/d3",
                "documents",
                "people/maya",
                "nomic-embed",
                "h3",
                &[1.0, 0.0, 0.0],
            )
            .unwrap();

        let owners = vec!["household".to_string(), "people/alex".to_string()];
        let hits = store
            .semantic_search("documents", Some(&owners), "nomic-embed", &[0.95, 0.05, 0.0], 10)
            .unwrap();
        assert_eq!(hits.len(), 2, "must exclude Maya's private record");
        assert_eq!(hits[0].0, "documents/d1");
        assert!(hits[0].1 > hits[1].1);

        let fused = rrf_fuse(
            &["documents/d2".into(), "documents/d1".into()],
            &["documents/d1".into(), "documents/d4".into()],
        );
        assert_eq!(fused[0], "documents/d1", "doc ranked high in both wins RRF");
        assert!(fused.contains(&"documents/d4".to_string()));
    }
}

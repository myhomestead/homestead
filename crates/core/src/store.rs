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

use crate::db::{
    params, params_from_iter, DbBackend, DbConn as Connection, OptionalExt as OptionalExtension,
    SqlRow, SqlValue, SqliteBackend,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::filter::{self, FieldMap};
use crate::schema::{self, Collection};
use crate::{ids, merge, timefmt, Error, Result};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS records (
    collection     TEXT NOT NULL,
    parent         TEXT NOT NULL DEFAULT '',
    id             TEXT NOT NULL,
    path           TEXT NOT NULL UNIQUE,
    owner          TEXT NOT NULL,
    data           TEXT NOT NULL,
    revision       INTEGER NOT NULL,
    create_time    TEXT NOT NULL,
    update_time    TEXT NOT NULL,
    delete_time    TEXT,
    schema_version INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (collection, parent, id)
);
CREATE TABLE IF NOT EXISTS changes (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    collection  TEXT NOT NULL,
    parent      TEXT NOT NULL DEFAULT '',
    id          TEXT NOT NULL,
    path        TEXT NOT NULL DEFAULT '',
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
CREATE TABLE IF NOT EXISTS record_embeddings (
    path        TEXT NOT NULL,
    collection  TEXT NOT NULL,
    owner       TEXT NOT NULL,
    model_id    TEXT NOT NULL,
    chunk_index INTEGER NOT NULL DEFAULT 0,
    text_hash   TEXT NOT NULL,
    vector_blob BLOB,
    vector_json TEXT NOT NULL DEFAULT '',
    update_time TEXT NOT NULL,
    PRIMARY KEY (path, model_id, chunk_index)
);
CREATE INDEX IF NOT EXISTS record_embeddings_by_coll ON record_embeddings (collection, model_id);
CREATE INDEX IF NOT EXISTS record_embeddings_by_path ON record_embeddings (path, model_id);
"#;

pub const DEFAULT_PAGE_SIZE: i64 = 50;
pub const MAX_PAGE_SIZE: i64 = 1000;

/// One resource as the API returns it.
#[derive(Debug, Clone)]
pub struct Resource {
    /// Canonical parent-qualified collection key (`"projects"` or `"projects/tasks"`).
    pub collection: String,
    /// Parent resource path (`""` for top-level, `"projects/pr1"` for nested).
    pub parent: String,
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
    /// Leaf collection segment (`"projects/tasks"` -> `"tasks"`).
    pub fn segment(&self) -> &str {
        crate::paths::collection_segment(&self.collection)
    }

    pub fn path(&self) -> String {
        crate::paths::join_resource_path(&self.parent, self.segment(), &self.id)
    }

    /// Strong ETag for the current revision.
    pub fn etag(&self) -> String {
        format!("\"r{}\"", self.revision)
    }

    /// The JSON body: the type's fields plus AEP's output-only fields.
    pub fn to_json(&self) -> Value {
        let mut out = self.data.clone();
        out.insert("path".into(), self.path().into());
        if !self.parent.is_empty() {
            out.insert("parent".into(), self.parent.clone().into());
        }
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
    "parent",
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
    /// Optional parent filter for nested collections (exact parent path or AEP-159 `-` wildcard).
    pub parent: Option<crate::paths::ParentQuery>,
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
    pub(crate) db: Arc<dyn DbBackend>,
    /// Folder holding local temp staging files and (when using LocalFsBlobBackend) uploaded files.
    pub(crate) blob_dir: std::path::PathBuf,
    /// Pluggable content-addressed blob storage backend (Local FS by default, or S3/R2).
    pub(crate) blob_backend: Arc<dyn crate::blob_store::BlobBackend>,
    /// Optional local `0o600` sidecar file (`<db>.ai-secrets`) holding cloud AI
    /// API keys and ChatGPT OAuth tokens strictly outside SQLite and `blob_dir`.
    pub(crate) ai_secret_path: Option<std::path::PathBuf>,
    /// In-memory cache of cloud AI secrets (also used for `open_in_memory`).
    pub(crate) ai_secrets: Mutex<crate::ai::AiSecrets>,
    /// In-memory cache of transitive group membership (`subject` -> `(cached_at, sorted groups/{id})`).
    pub(crate) group_cache: Mutex<HashMap<String, (std::time::Instant, Vec<String>)>>,
    /// In-memory cache of compiled collection CEL policies (`collection` -> `(cached_at, compiled AST)`).
    pub(crate) policy_cache:
        Mutex<HashMap<String, (std::time::Instant, Arc<crate::policy::CompiledCollectionPolicy>)>>,
    /// Optional cache expiration TTL for remote multi-replica databases (`None` for local SQLite).
    pub(crate) remote_cache_ttl: Mutex<Option<std::time::Duration>>,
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

/// Upgrades a pre-nested-collections `records` table (PK `(collection, id)`) to the
/// hierarchical schema (PK `(collection, parent, id)` + `UNIQUE(path)`) without data loss.
fn migrate_records_for_nesting(conn: &Connection) -> Result<()> {
    let has_parent = conn
        .prepare("SELECT 1 FROM pragma_table_info('records') WHERE name = 'parent'")?
        .exists([])?;
    if has_parent {
        return Ok(());
    }
    let has_schema_version = conn
        .prepare("SELECT 1 FROM pragma_table_info('records') WHERE name = 'schema_version'")?
        .exists([])?;
    let schema_version_expr = if has_schema_version {
        "schema_version"
    } else {
        "1"
    };
    let has_created_by = conn
        .prepare("SELECT 1 FROM pragma_table_info('records') WHERE name = 'created_by'")?
        .exists([])?;
    let created_by_expr = if has_created_by { "created_by" } else { "NULL" };
    conn.execute_batch(&format!(
        "BEGIN IMMEDIATE;
         CREATE TABLE records_v2 (
             collection     TEXT NOT NULL,
             parent         TEXT NOT NULL DEFAULT '',
             id             TEXT NOT NULL,
             path           TEXT NOT NULL UNIQUE,
             owner          TEXT NOT NULL,
             data           TEXT NOT NULL,
             revision       INTEGER NOT NULL,
             create_time    TEXT NOT NULL,
             update_time    TEXT NOT NULL,
             delete_time    TEXT,
             schema_version INTEGER NOT NULL DEFAULT 1,
             created_by     TEXT,
             PRIMARY KEY (collection, parent, id)
         );
         INSERT INTO records_v2 (collection, parent, id, path, owner, data, revision, create_time, update_time, delete_time, schema_version, created_by)
         SELECT collection, '', id, collection || '/' || id, owner, data, revision, create_time, update_time, delete_time, {schema_version_expr}, {created_by_expr}
         FROM records;
         DROP TABLE records;
         ALTER TABLE records_v2 RENAME TO records;
         COMMIT;"
    ))?;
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
    conn.execute_batch(crate::ai::SCHEMA)?;
    conn.execute_batch(crate::feed::SCHEMA)?;
    conn.execute_batch(crate::oauth::SCHEMA)?;
    conn.execute_batch(crate::device_flow::SCHEMA)?;
    conn.execute_batch(crate::search::SCHEMA)?;
    conn.execute_batch(crate::operations::SCHEMA)?;
    conn.execute_batch(crate::proposals::SCHEMA)?;
    conn.execute_batch(crate::groups::SCHEMA)?;
    conn.execute_batch(crate::grants::SCHEMA)?;
    conn.execute_batch(crate::guardrails::SCHEMA)?;
    conn.execute_batch(crate::hooks::SCHEMA)?;
    conn.execute_batch(crate::manifest::SCHEMA)?;
    migrate_records_for_nesting(conn)?;
    for (table, column, decl) in [
        ("records", "created_by", "TEXT"),
        ("changes", "person", "TEXT"),
        ("changes", "parent", "TEXT NOT NULL DEFAULT ''"),
        ("changes", "path", "TEXT NOT NULL DEFAULT ''"),
        ("agent_connections", "propose_scopes", "TEXT NOT NULL DEFAULT '[]'"),
        ("agent_connections", "write_scopes", "TEXT NOT NULL DEFAULT '[]'"),
        ("agent_connections", "blobs_read", "INTEGER NOT NULL DEFAULT 0"),
        ("agent_connections", "include_builder", "INTEGER NOT NULL DEFAULT 1"),
        ("tokens", "connection", "TEXT"),
        ("tokens", "cel_constraint", "TEXT"),
        ("tokens", "scopes_override", "TEXT"),
        ("tokens", "origin_hook", "TEXT"),
        ("tokens", "trigger_depth", "INTEGER NOT NULL DEFAULT 0"),
        ("collections", "parent", "TEXT"),
        ("collections", "policy", "TEXT"),
        ("apps", "client_kind", "TEXT NOT NULL DEFAULT 'app'"),
        ("hooks", "ai_config_json", "TEXT"),
        ("actions", "ai_config_json", "TEXT"),
        ("proposals", "undo_log_json", "TEXT"),
        ("proposals", "undone_by", "TEXT"),
        ("proposals", "undone_time", "TEXT"),
        ("proposals", "approvers", "TEXT NOT NULL DEFAULT '[]'"),
        ("auth_verification_tokens", "groups_json", "TEXT NOT NULL DEFAULT '[]'"),
        ("auth_verification_tokens", "metadata_json", "TEXT NOT NULL DEFAULT '{}'"),
    ] {
        add_column(conn, table, column, decl)?;
    }
    conn.execute_batch(
        "UPDATE changes SET path = collection || '/' || id WHERE path = '';
         CREATE INDEX IF NOT EXISTS records_by_coll_owner ON records (collection, owner);
         CREATE INDEX IF NOT EXISTS records_by_coll_parent ON records (collection, parent, delete_time);
         CREATE INDEX IF NOT EXISTS records_by_parent ON records (parent, delete_time);
         CREATE INDEX IF NOT EXISTS changes_by_path ON changes (path, revision);",
    )?;
    crate::groups::ensure_builtin_groups_conn(conn)?;
    conn.execute_batch("DROP TABLE IF EXISTS record_fts;")?;
    migrate_record_embeddings_conn(conn)?;
    crate::search::backfill_if_empty_conn(conn)?;
    Ok(())
}

impl Store {
    /// Opens the database at `path`. Uploaded files go in a `<path>.files`
    /// folder beside it, and local AI secrets go in `<path>.ai-secrets`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let mut dir = path.as_os_str().to_owned();
        dir.push(".files");
        let dir_path = std::path::PathBuf::from(dir);
        let backend = Arc::new(crate::blob_store::LocalFsBlobBackend::new(dir_path.clone())?);
        Self::open_with_blob_backend(path, backend)
    }

    /// Opens the database at `path` using a custom [`crate::BlobBackend`] (such as S3 / Cloudflare R2).
    pub fn open_with_blob_backend(
        path: impl AsRef<Path>,
        blob_backend: Arc<dyn crate::blob_store::BlobBackend>,
    ) -> Result<Self> {
        let path = path.as_ref();
        let mut dir = path.as_os_str().to_owned();
        dir.push(".files");
        let mut secret = path.as_os_str().to_owned();
        secret.push(".ai-secrets");
        let db: Arc<dyn DbBackend> = Arc::new(SqliteBackend::open(path)?);
        Self::init(db, dir.into(), blob_backend, Some(secret.into()))
    }

    /// Opens a store backed by any pluggable [`DbBackend`] (e.g., local SQLite or custom backend)
    /// and a local filesystem blob directory.
    pub fn open_with_db(db: Arc<dyn DbBackend>, blob_dir: std::path::PathBuf) -> Result<Self> {
        let blob_backend = Arc::new(crate::blob_store::LocalFsBlobBackend::new(
            blob_dir.clone(),
        )?);
        Self::open_with_db_and_blobs(db, blob_dir, blob_backend, None)
    }

    /// Opens a store backed by both a pluggable [`DbBackend`] and a pluggable [`crate::BlobBackend`].
    pub fn open_with_db_and_blobs(
        db: Arc<dyn DbBackend>,
        blob_dir: std::path::PathBuf,
        blob_backend: Arc<dyn crate::blob_store::BlobBackend>,
        ai_secret_path: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        Self::init(db, blob_dir, blob_backend, ai_secret_path)
    }

    /// An in-memory database, with uploaded blobs in a fresh temporary folder.
    pub fn open_in_memory() -> Result<Self> {
        let id = ids::random(12);
        let dir = std::env::temp_dir().join(format!("homestead-{id}"));
        let backend = Arc::new(crate::blob_store::LocalFsBlobBackend::new(dir.clone())?);
        let db: Arc<dyn DbBackend> = Arc::new(SqliteBackend::open_in_memory()?);
        Self::init(db, dir, backend, None)
    }

    /// An in-memory database backed by a custom [`crate::BlobBackend`].
    pub fn open_in_memory_with_blob_backend(
        blob_backend: Arc<dyn crate::blob_store::BlobBackend>,
    ) -> Result<Self> {
        let id = ids::random(12);
        let dir = std::env::temp_dir().join(format!("homestead-{id}"));
        let db: Arc<dyn DbBackend> = Arc::new(SqliteBackend::open_in_memory()?);
        Self::init(db, dir, blob_backend, None)
    }

    /// Returns the active [`DbBackend`].
    pub fn db_backend(&self) -> &Arc<dyn DbBackend> {
        &self.db
    }

    /// Returns the active [`crate::BlobBackend`].
    pub fn blob_backend(&self) -> &Arc<dyn crate::blob_store::BlobBackend> {
        &self.blob_backend
    }

    /// Returns `true` when blobs are stored on the local filesystem.
    pub fn is_local_blob_backend(&self) -> bool {
        self.blob_backend.kind() == "local"
    }

    fn init(
        db: Arc<dyn DbBackend>,
        blob_dir: std::path::PathBuf,
        blob_backend: Arc<dyn crate::blob_store::BlobBackend>,
        ai_secret_path: Option<std::path::PathBuf>,
    ) -> Result<Self> {
        std::fs::create_dir_all(&blob_dir)
            .map_err(|e| Error::Internal(format!("can't create {}: {e}", blob_dir.display())))?;
        let conn = Connection::from_backend(Arc::clone(&db));
        if !db.is_remote() {
            conn.execute_batch("PRAGMA journal_mode = WAL;")?;
        }
        ensure_schema(&conn)?;
        let initial_secrets = ai_secret_path
            .as_deref()
            .map(crate::ai::read_secrets_file)
            .unwrap_or_default();
        let default_remote_ttl = if db.is_remote() {
            let ms = std::env::var("HOMESTEAD_REMOTE_CACHE_TTL_MS")
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(5_000);
            if ms == 0 {
                None
            } else {
                Some(std::time::Duration::from_millis(ms))
            }
        } else {
            None
        };
        Ok(Store {
            db,
            blob_dir,
            blob_backend,
            ai_secret_path,
            ai_secrets: Mutex::new(initial_secrets),
            group_cache: Mutex::new(HashMap::new()),
            policy_cache: Mutex::new(HashMap::new()),
            remote_cache_ttl: Mutex::new(default_remote_ttl),
            change_observer: Mutex::new(None),
            schema_observer: Mutex::new(None),
            outbox_observer: Mutex::new(None),
        })
    }

    pub(crate) fn conn(&self) -> Connection {
        Connection::from_backend(Arc::clone(&self.db))
    }

    /// Configures the expiration TTL for in-memory `group_cache` and `policy_cache`.
    /// Defaults to `Some(5s)` for remote databases (`DbBackend::is_remote()`) and `None` for local SQLite.
    pub fn set_remote_cache_ttl(&self, ttl: Option<std::time::Duration>) {
        *self
            .remote_cache_ttl
            .lock()
            .expect("remote_cache_ttl lock") = ttl;
    }

    /// Returns the active in-memory cache TTL, if any.
    pub fn remote_cache_ttl(&self) -> Option<std::time::Duration> {
        *self.remote_cache_ttl.lock().expect("remote_cache_ttl lock")
    }

    /// Clears in-memory group and compiled policy caches (used when a remote peer replica writes).
    pub fn invalidate_caches(&self) {
        self.invalidate_group_cache();
        self.invalidate_policy_cache(None);
    }

    /// Returns a compact deterministic fingerprint of all registered collection schemas and policies,
    /// allowing multi-replica servers to detect schema updates committed by peer instances.
    pub fn schema_fingerprint(&self) -> Result<String> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT name, fields, COALESCE(policy, '') FROM collections ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let name: String = r.get(0)?;
            let fields: String = r.get(1)?;
            let policy: String = r.get(2)?;
            Ok((name, fields, policy))
        })?;
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        for row in rows {
            let (name, fields, policy) = row?;
            hasher.update(name.as_bytes());
            hasher.update(b"\0");
            hasher.update(fields.as_bytes());
            hasher.update(b"\0");
            hasher.update(policy.as_bytes());
            hasher.update(b"\n");
        }
        let digest = hasher.finalize();
        Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
    }

    /// Flushes queued database writes on graceful shutdown.
    ///
    /// For local SQLite, runs a non-blocking `PRAGMA wal_checkpoint(PASSIVE)` through
    /// the FIFO single-writer worker thread so every prior write is guaranteed committed
    /// and unblocked WAL frames are flushed without contending with external WAL readers
    /// such as Litestream. No-op for remote databases.
    pub fn flush_on_shutdown(&self) -> Result<()> {
        if self.db.is_remote() {
            return Ok(());
        }
        let _ = self.conn().query_rows("PRAGMA wal_checkpoint(PASSIVE)", [])?;
        Ok(())
    }

    /// Returns the cached compiled policy AST for `collection`, compiling on first miss.
    pub(crate) fn compiled_policy(
        &self,
        collection: &str,
    ) -> Result<Option<Arc<crate::policy::CompiledCollectionPolicy>>> {
        let ttl = self.remote_cache_ttl();
        if let Some((cached_at, cached)) = self
            .policy_cache
            .lock()
            .expect("policy_cache lock")
            .get(collection)
            .cloned()
        {
            if ttl.is_none_or(|max_age| cached_at.elapsed() < max_age) {
                return Ok(Some(cached));
            }
        }
        let coll = match self.collection(collection) {
            Ok(c) => c,
            Err(_) => {
                self.policy_cache
                    .lock()
                    .expect("policy_cache lock")
                    .remove(collection);
                return Ok(None);
            }
        };
        let Some(policy) = coll.policy.as_ref() else {
            self.policy_cache
                .lock()
                .expect("policy_cache lock")
                .remove(collection);
            return Ok(None);
        };
        let compiled = Arc::new(policy.compile()?);
        self.policy_cache.lock().expect("policy_cache lock").insert(
            collection.to_string(),
            (std::time::Instant::now(), Arc::clone(&compiled)),
        );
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

    /// Lists collections: built-in `users` first, followed by registered
    /// custom collections in alphabetical order.
    pub fn collections(&self) -> Result<Vec<Collection>> {
        let users = {
            let conn = self.conn();
            users_collection_conn(&conn)?
        };
        self.collections_with_builtin(users)
    }

    fn collections_with_builtin(&self, builtin: Collection) -> Result<Vec<Collection>> {
        let conn = self.conn();
        let mut out = vec![builtin];
        let mut stmt = conn.prepare(
            "SELECT name, parent, type_name, id_prefix, description, fields, policy
             FROM collections WHERE name != 'users' ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], row_to_collection)?;
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    /// Looks up a collection by name (`users` or a registered custom collection).
    pub fn collection(&self, name: &str) -> Result<Collection> {
        collection_for_conn(&self.conn(), name)
    }

    /// Returns direct child collections of `parent_name` (e.g. `"projects"` or `"users"`).
    pub fn child_collections(&self, parent_name: &str) -> Result<Vec<Collection>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT name, parent, type_name, id_prefix, description, fields, policy
             FROM collections WHERE parent = ?1 ORDER BY name ASC",
        )?;
        let rows = stmt.query_map(params![parent_name], row_to_collection)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    /// Registers a single custom collection.
    pub fn register_collection(&self, spec: &Collection, actor: &str) -> Result<Collection> {
        let mut created = self.register_collections(std::slice::from_ref(spec), actor)?;
        Ok(created.remove(0))
    }

    /// Transactionally validates and registers a batch of custom collections.
    /// `Kind::Reference` targets and `parent` links may point to `"users"`, `"blobs"`
    /// (for references), an already registered collection, or another collection in the same batch.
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
            if let Some(parent_key) = coll.parent.as_deref() {
                if parent_key == coll.name {
                    return Err(Error::invalid(format!(
                        "collection \"{}\" cannot be its own parent",
                        coll.name
                    )));
                }
                let parent_ok = parent_key == "users"
                    || batch_names.contains(parent_key)
                    || collection_exists_conn(&tx, parent_key)?;
                if !parent_ok {
                    return Err(Error::invalid(format!(
                        "collection \"{}\" references unknown parent collection \"{parent_key}\"",
                        coll.name
                    )));
                }
            }
        }
        for coll in &normalized {
            for target in schema::reference_targets(coll) {
                let ok = target == "users"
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
                "INSERT INTO collections (name, parent, type_name, id_prefix, description, fields, policy, created_by, create_time, update_time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    coll.name,
                    coll.parent,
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
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let is_users = spec.name == "users";
        let existing = if is_users {
            users_collection_conn(&tx)?
        } else {
            get_collection_conn(&tx, &spec.name)?
        };
        let mut merged = spec.clone();
        if merged.parent.is_none() {
            merged.parent = existing.parent.clone();
        } else if merged.parent != existing.parent {
            return Err(Error::invalid(
                "cannot change a collection's parent after creation",
            ));
        }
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
                "INSERT INTO collections (name, parent, type_name, id_prefix, description, fields, policy, created_by, create_time, update_time)
                 VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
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

    /// Deletes a custom collection when it has no live records or child collections.
    pub fn delete_collection(&self, name: &str) -> Result<()> {
        self.delete_collection_force(name, false)
    }

    /// Deletes a custom collection; refuses `"users"` even when `force` is true,
    /// refuses collections still referenced by another collection outside the deleted
    /// subtree (even when `force` is true), and refuses collections with child collections
    /// or live records unless `force` is true.
    pub fn delete_collection_force(&self, name: &str, force: bool) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let (deleted_names, last_seq) = delete_collection_subtree_on_tx(&tx, name, force)?;
        tx.commit()?;
        drop(conn);
        for d in &deleted_names {
            self.invalidate_policy_cache(Some(d));
        }
        self.notify_change_seq(last_seq);
        self.notify_schema_changed();
        Ok(())
    }

    /// Creates a top-level resource. `id` is optional and caller-chosen (AEP-133).
    pub fn create(
        &self,
        collection: &str,
        id: Option<&str>,
        body: Value,
        actor: &str,
    ) -> Result<Resource> {
        let person = (actor.starts_with("users/") || actor.starts_with("superusers/")).then_some(actor);
        self.create_as(collection, id, body, actor, person)
    }

    /// Creates a nested (or top-level when `parent == ""`) resource.
    pub fn create_in_parent(
        &self,
        collection: &str,
        parent: &str,
        id: Option<&str>,
        body: Value,
        actor: &str,
    ) -> Result<Resource> {
        let person = (actor.starts_with("users/") || actor.starts_with("superusers/")).then_some(actor);
        self.create_in_parent_as(collection, parent, id, body, actor, person)
    }

    /// Validates a create payload against the collection schema without writing to SQLite.
    /// Returns the normalized JSON body (including `owner`).
    pub fn validate_create_body(&self, collection: &str, body: Value) -> Result<Value> {
        self.validate_create_body_in_parent(collection, "", body)
    }

    /// Validates a create payload in `parent` (inheriting parent's owner when omitted).
    pub fn validate_create_body_in_parent(
        &self,
        collection: &str,
        parent: &str,
        body: Value,
    ) -> Result<Value> {
        let coll = self.collection(collection)?;
        let canonical_parent =
            crate::paths::validate_parent_for_collection(parent, coll.parent.as_deref())?;
        let default_owner = if canonical_parent.is_empty() {
            "household".to_string()
        } else {
            let conn = self.conn();
            let p = get_row_by_path(&conn, &canonical_parent)?;
            if p.delete_time.is_some() {
                return Err(Error::NotFound(format!("{canonical_parent} not found")));
            }
            p.owner
        };
        let now = timefmt::now();
        let (owner, mut data) = split_body_for_create(&coll, body, &default_owner, &now)?;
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
        let (owner, mut data) =
            split_body_for_update(&coll, &existing.data, merged, &existing.owner)?;
        data.insert("owner".into(), owner.into());
        Ok(Value::Object(data))
    }

    /// Creates a top-level resource with explicit acting `person`.
    pub fn create_as(
        &self,
        collection: &str,
        id: Option<&str>,
        body: Value,
        actor: &str,
        person: Option<&str>,
    ) -> Result<Resource> {
        self.create_in_parent_as_with_outbox(collection, "", id, body, actor, person, None)
            .map(|(res, _)| res)
    }

    /// Creates a resource inside `parent` with explicit acting `person`.
    pub fn create_in_parent_as(
        &self,
        collection: &str,
        parent: &str,
        id: Option<&str>,
        body: Value,
        actor: &str,
        person: Option<&str>,
    ) -> Result<Resource> {
        self.create_in_parent_as_with_outbox(collection, parent, id, body, actor, person, None)
            .map(|(res, _)| res)
    }

    /// Creates a top-level resource and, when `outbox_ctx` is provided, atomically enqueues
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
        self.create_in_parent_as_with_outbox(collection, "", id, body, actor, person, outbox_ctx)
    }

    /// Creates a nested (or top-level when `parent == ""`) resource and, when `outbox_ctx`
    /// is provided, atomically enqueues matching `after_create` hook invocations in the same
    /// SQLite transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn create_in_parent_as_with_outbox(
        &self,
        collection: &str,
        parent: &str,
        id: Option<&str>,
        body: Value,
        actor: &str,
        person: Option<&str>,
        outbox_ctx: Option<&crate::hooks::OutboxEventContext>,
    ) -> Result<(Resource, Vec<crate::hooks::Invocation>)> {
        let coll = self.collection(collection)?;
        let canonical_parent =
            crate::paths::validate_parent_for_collection(parent, coll.parent.as_deref())?;
        let id = match id {
            Some(id) => {
                ids::validate(id)?;
                id.to_string()
            }
            None => ids::generate(&coll.id_prefix),
        };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let default_owner = if canonical_parent.is_empty() {
            "household".to_string()
        } else {
            let parent_rec = get_row_by_path(&tx, &canonical_parent)?;
            if parent_rec.delete_time.is_some() {
                return Err(Error::NotFound(format!("{canonical_parent} not found")));
            }
            parent_rec.owner
        };
        let now = timefmt::now();
        let (owner, data) = split_body_for_create(&coll, body, &default_owner, &now)?;
        let created_by = Some(person.unwrap_or(actor).to_string());
        let res = Resource {
            collection: coll.name.clone(),
            parent: canonical_parent,
            id,
            owner,
            data,
            revision: 1,
            created_by,
            create_time: now.clone(),
            update_time: now,
            delete_time: None,
        };
        let full_path = res.path();
        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM records WHERE path = ?1",
                params![full_path],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Err(Error::AlreadyExists(format!(
                "{full_path} already exists"
            )));
        }
        tx.execute(
            "INSERT INTO records (collection, parent, id, path, owner, data, revision, create_time, update_time, created_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                res.collection,
                res.parent,
                res.id,
                full_path,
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
        self.notify_change_seq(seq);
        self.notify_outbox_invocations(&enqueued);
        Ok((res, enqueued))
    }

    /// Gets a top-level resource. Soft-deleted resources are still returned, with
    /// `delete_time` set, so they can be inspected and restored.
    pub fn get(&self, collection: &str, id: &str) -> Result<Resource> {
        self.collection(collection)?;
        let conn = self.conn();
        get_row(&conn, collection, id)
    }

    /// Gets any top-level or nested resource by its canonical AEP-122 `path`.
    pub fn get_by_path(&self, path: &str) -> Result<Resource> {
        let parsed = crate::paths::parse_resource_path(path)?;
        self.collection(&parsed.collection)?;
        let conn = self.conn();
        get_row_by_path(&conn, &parsed.full_path())
    }

    pub fn list(&self, collection: &str, params: &ListParams) -> Result<ListResult> {
        let coll = self.collection(collection)?;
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
            "SELECT collection, parent, id, owner, data, revision, create_time, update_time, delete_time, created_by
             FROM records WHERE collection = ?",
        );
        let mut values: Vec<SqlValue> = vec![SqlValue::Text(collection.to_string())];
        if let Some(parent_q) = &params.parent {
            match parent_q {
                crate::paths::ParentQuery::Exact(p) => {
                    sql.push_str(" AND parent = ?");
                    values.push(SqlValue::Text(p.clone()));
                }
                crate::paths::ParentQuery::Wildcard { .. } => {
                    if let Some(glob) = parent_q.sql_glob() {
                        sql.push_str(" AND parent GLOB ?");
                        values.push(SqlValue::Text(glob));
                    }
                }
            }
        } else if coll.parent.is_none() {
            sql.push_str(" AND parent = ''");
        }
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
                let mut coll_keys: Vec<String> = vec![collection.to_string()];
                for anc in crate::paths::collection_key_ancestors(collection) {
                    coll_keys.push(anc.to_string());
                }
                let cmarks = vec!["?"; coll_keys.len()].join(", ");
                let now = timefmt::now();
                clauses.push(format!(
                    "EXISTS (SELECT 1 FROM grants g WHERE g.effect IN ('allow', 'require_proposal') AND (g.expire_time IS NULL OR g.expire_time > ?) AND g.subject IN ({smarks}) AND (g.resource = records.path OR substr(records.path, 1, length(g.resource) + 1) = g.resource || '/' OR g.resource IN ({cmarks}) OR g.resource = '*'))"
                ));
                values.push(SqlValue::Text(now));
                values.extend(grant_subjects.iter().cloned().map(SqlValue::Text));
                values.extend(coll_keys.into_iter().map(SqlValue::Text));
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
        let search_plan = match params.search.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(q) => match crate::search::parse_fts_query(q) {
                Some(p) => Some(p),
                None => {
                    return Ok(ListResult {
                        results: Vec::new(),
                        next_page_token: None,
                    });
                }
            },
            None => None,
        };
        let mut active_search_strict = true;
        let base_sql = sql.clone();
        let base_values = values.clone();
        if let Some(ref plan) = search_plan {
            sql.push_str(
                " AND path IN (SELECT path FROM records_fts WHERE collection = ? AND records_fts MATCH ?)",
            );
            values.push(SqlValue::Text(collection.to_string()));
            values.push(SqlValue::Text(plan.strict.clone()));
        }
        let order_sql = order_clause(params.order_by.as_deref(), &cols)?;
        sql.push_str(&format!(" ORDER BY {order_sql}"));

        let run_list_query = |query_sql: &str,
                              query_values: Vec<SqlValue>,
                              is_strict: bool|
         -> Result<ListResult> {
            if let Some((actor, admin_unrestricted, _, _)) = policy_filter {
                let mut stmt = conn.prepare(query_sql)?;
                let mapped = stmt.query_map(params_from_iter(query_values), row_to_resource)?;
                let mut results = Vec::with_capacity((page_size + 1) as usize);
                let mut skipped: i64 = 0;
                let mut has_more = false;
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
                        if let Some(ref plan) = search_plan {
                            let hay = format!(
                                "{} {}",
                                crate::search::extract_title(&rec.id, &rec.data),
                                crate::search::extract_body(&rec.data)
                            );
                            if !crate::search::visible_text_matches_plan(&hay, plan, is_strict) {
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

            let mut paged_sql = query_sql.to_string();
            let mut paged_values = query_values;
            paged_sql.push_str(" LIMIT ? OFFSET ?");
            paged_values.push(SqlValue::Integer(page_size + 1));
            paged_values.push(SqlValue::Integer(offset));

            let mut stmt = conn.prepare(&paged_sql)?;
            let mut results = stmt
                .query_map(params_from_iter(paged_values), row_to_resource)?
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
        };

        let first = run_list_query(&sql, values, active_search_strict)?;
        if first.results.is_empty() && offset == 0 {
            if let Some(ref plan) = search_plan {
                if let Some(ref relaxed) = plan.relaxed {
                    active_search_strict = false;
                    let mut relaxed_sql = base_sql;
                    let mut relaxed_values = base_values;
                    relaxed_sql.push_str(
                        " AND path IN (SELECT path FROM records_fts WHERE collection = ? AND records_fts MATCH ?)",
                    );
                    relaxed_values.push(SqlValue::Text(collection.to_string()));
                    relaxed_values.push(SqlValue::Text(relaxed.clone()));
                    relaxed_sql.push_str(&format!(" ORDER BY {order_sql}"));
                    return run_list_query(&relaxed_sql, relaxed_values, active_search_strict);
                }
            }
        }
        Ok(first)
    }

    /// Applies a JSON Merge Patch (AEP-134) to a top-level resource.
    pub fn update(
        &self,
        collection: &str,
        id: &str,
        patch: Value,
        if_match: Option<&str>,
        actor: &str,
    ) -> Result<Resource> {
        let person = (actor.starts_with("users/") || actor.starts_with("superusers/")).then_some(actor);
        self.update_as(collection, id, patch, if_match, actor, person)
    }

    /// Applies a JSON Merge Patch (AEP-134) to any top-level or nested resource by canonical `path`.
    pub fn update_by_path(
        &self,
        path: &str,
        patch: Value,
        if_match: Option<&str>,
        actor: &str,
    ) -> Result<Resource> {
        let person = (actor.starts_with("users/") || actor.starts_with("superusers/")).then_some(actor);
        self.update_by_path_as(path, patch, if_match, actor, person)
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

    pub fn update_by_path_as(
        &self,
        path: &str,
        patch: Value,
        if_match: Option<&str>,
        actor: &str,
        person: Option<&str>,
    ) -> Result<Resource> {
        self.update_by_path_as_with_outbox(path, patch, if_match, actor, person, None)
            .map(|(res, _)| res)
    }

    /// Updates a top-level resource and, when `outbox_ctx` is provided, atomically enqueues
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
        self.update_by_path_as_with_outbox(
            &format!("{collection}/{id}"),
            patch,
            if_match,
            actor,
            person,
            outbox_ctx,
        )
    }

    /// Updates any top-level or nested resource by canonical `path` and enqueues `after_update` hooks.
    #[allow(clippy::too_many_arguments)]
    pub fn update_by_path_as_with_outbox(
        &self,
        path: &str,
        patch: Value,
        if_match: Option<&str>,
        actor: &str,
        person: Option<&str>,
        outbox_ctx: Option<&crate::hooks::OutboxEventContext>,
    ) -> Result<(Resource, Vec<crate::hooks::Invocation>)> {
        let parsed = crate::paths::parse_resource_path(path)?;
        let coll = self.collection(&parsed.collection)?;
        let canonical = parsed.full_path();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let current = get_row_by_path(&tx, &canonical)?;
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
        let (owner, data) = split_body_for_update(&coll, &current.data, merged, &current.owner)?;

        let updated = Resource {
            owner,
            data,
            revision: current.revision + 1,
            update_time: timefmt::now(),
            ..current
        };
        tx.execute(
            "UPDATE records SET owner = ?2, data = ?3, revision = ?4, update_time = ?5
             WHERE path = ?1",
            params![
                canonical,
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
        let person = (actor.starts_with("users/") || actor.starts_with("superusers/")).then_some(actor);
        self.delete_by_path_as_with_outbox(
            &format!("{collection}/{id}"),
            if_match,
            false,
            actor,
            person,
            None,
        )
        .map(|(res, _)| res)
    }

    /// Soft deletes any top-level or nested resource by canonical `path`.
    /// Per AEP-135, returns `409 Conflict` if live child resources exist and `force == false`.
    pub fn delete_by_path(
        &self,
        path: &str,
        if_match: Option<&str>,
        force: bool,
        actor: &str,
    ) -> Result<Resource> {
        let person = (actor.starts_with("users/") || actor.starts_with("superusers/")).then_some(actor);
        self.delete_by_path_as_with_outbox(path, if_match, force, actor, person, None)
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
        self.delete_by_path_as_with_outbox(
            &format!("{collection}/{id}"),
            if_match,
            false,
            actor,
            person,
            None,
        )
        .map(|(res, _)| res)
    }

    /// Soft-deletes a top-level resource and atomically enqueues `after_delete` hook invocations.
    pub fn delete_as_with_outbox(
        &self,
        collection: &str,
        id: &str,
        if_match: Option<&str>,
        actor: &str,
        person: Option<&str>,
        outbox_ctx: Option<&crate::hooks::OutboxEventContext>,
    ) -> Result<(Resource, Vec<crate::hooks::Invocation>)> {
        self.delete_by_path_as_with_outbox(
            &format!("{collection}/{id}"),
            if_match,
            false,
            actor,
            person,
            outbox_ctx,
        )
    }

    /// Soft-deletes any resource by `path` (with optional AEP-135 cascading `force`) and
    /// atomically enqueues `after_delete` hooks.
    #[allow(clippy::too_many_arguments)]
    pub fn delete_by_path_as_with_outbox(
        &self,
        path: &str,
        if_match: Option<&str>,
        force: bool,
        actor: &str,
        person: Option<&str>,
        outbox_ctx: Option<&crate::hooks::OutboxEventContext>,
    ) -> Result<(Resource, Vec<crate::hooks::Invocation>)> {
        self.set_deleted_by_path_as_with_outbox(
            path, if_match, actor, person, true, force, outbox_ctx,
        )
    }

    pub fn undelete(
        &self,
        collection: &str,
        id: &str,
        if_match: Option<&str>,
        actor: &str,
    ) -> Result<Resource> {
        let person = (actor.starts_with("users/") || actor.starts_with("superusers/")).then_some(actor);
        self.undelete_by_path_as(&format!("{collection}/{id}"), if_match, actor, person)
    }

    pub fn undelete_by_path(
        &self,
        path: &str,
        if_match: Option<&str>,
        actor: &str,
    ) -> Result<Resource> {
        let person = (actor.starts_with("users/") || actor.starts_with("superusers/")).then_some(actor);
        self.undelete_by_path_as(path, if_match, actor, person)
    }

    pub fn undelete_as(
        &self,
        collection: &str,
        id: &str,
        if_match: Option<&str>,
        actor: &str,
        person: Option<&str>,
    ) -> Result<Resource> {
        self.undelete_by_path_as(&format!("{collection}/{id}"), if_match, actor, person)
    }

    pub fn undelete_by_path_as(
        &self,
        path: &str,
        if_match: Option<&str>,
        actor: &str,
        person: Option<&str>,
    ) -> Result<Resource> {
        self.set_deleted_by_path_as_with_outbox(path, if_match, actor, person, false, false, None)
            .map(|(res, _)| res)
    }

    /// Counts live (`delete_time IS NULL`) descendants under `path`.
    pub fn count_live_children(&self, path: &str) -> Result<i64> {
        let conn = self.conn();
        let glob = format!("{path}/*");
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM records WHERE (parent = ?1 OR parent GLOB ?2) AND delete_time IS NULL",
            params![path, glob],
            |r| r.get(0),
        )?;
        Ok(count)
    }

    #[allow(clippy::too_many_arguments)]
    fn set_deleted_by_path_as_with_outbox(
        &self,
        path: &str,
        if_match: Option<&str>,
        actor: &str,
        person: Option<&str>,
        deleted: bool,
        force: bool,
        outbox_ctx: Option<&crate::hooks::OutboxEventContext>,
    ) -> Result<(Resource, Vec<crate::hooks::Invocation>)> {
        let parsed = crate::paths::parse_resource_path(path)?;
        let coll = self.collection(&parsed.collection)?;
        let canonical = parsed.full_path();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let current = get_row_by_path(&tx, &canonical)?;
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

        let now = timefmt::now();
        let mut enqueued = Vec::new();
        let mut last_seq = 0i64;

        if deleted {
            // AEP-135 cascading delete check: refuse unless `force == true`.
            let glob = format!("{canonical}/*");
            let live_children: Vec<Resource> = {
                let mut stmt = tx.prepare(
                    "SELECT collection, parent, id, owner, data, revision, create_time, update_time, delete_time, created_by
                     FROM records
                     WHERE (parent = ?1 OR parent GLOB ?2) AND delete_time IS NULL
                     ORDER BY length(path) DESC, path ASC",
                )?;
                let rows = stmt.query_map(params![canonical, glob], row_to_resource)?;
                let mut out = Vec::new();
                for r in rows {
                    out.push(r??);
                }
                out
            };
            if !live_children.is_empty() && !force {
                return Err(Error::Problem {
                    status: 409,
                    title: "Conflict".into(),
                    detail: format!(
                        "{} has {} live child resource(s); pass force=true to cascade delete",
                        current.path(),
                        live_children.len()
                    ),
                    field_errors: None,
                });
            }
            for child in live_children {
                let child_before = child.to_json();
                let child_path = child.path();
                let child_updated = Resource {
                    revision: child.revision + 1,
                    update_time: now.clone(),
                    delete_time: Some(now.clone()),
                    ..child
                };
                tx.execute(
                    "UPDATE records SET revision = ?2, update_time = ?3, delete_time = ?4
                     WHERE path = ?1",
                    params![
                        child_path,
                        child_updated.revision,
                        child_updated.update_time,
                        child_updated.delete_time
                    ],
                )?;
                last_seq = log_change(&tx, &child_updated, "delete", actor, person, None)?;
                if let Some(ctx) = outbox_ctx {
                    enqueued.extend(crate::hooks::enqueue_after_hooks_on_tx(
                        &tx,
                        &child_updated.collection,
                        crate::hooks::HookEvent::AfterDelete,
                        &child_updated,
                        Some(&child_before),
                        ctx,
                    )?);
                }
            }
        } else if !current.parent.is_empty() {
            // Cannot undelete a nested resource while its parent is soft-deleted or missing.
            let parent_rec = get_row_by_path(&tx, &current.parent)?;
            if parent_rec.delete_time.is_some() {
                return Err(Error::FailedPrecondition(format!(
                    "cannot undelete {} while parent {} is deleted",
                    current.path(),
                    current.parent
                )));
            }
        }

        let before_snapshot = current.to_json();
        let mut data = current.data.clone();
        if !deleted {
            coll.validate(&mut data)?;
        }
        let updated = Resource {
            data,
            revision: current.revision + 1,
            update_time: now.clone(),
            delete_time: deleted.then_some(now),
            ..current
        };
        tx.execute(
            "UPDATE records SET data = ?2, revision = ?3, update_time = ?4, delete_time = ?5
             WHERE path = ?1",
            params![
                canonical,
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
        if seq > last_seq {
            last_seq = seq;
        }
        if deleted {
            if let Some(ctx) = outbox_ctx {
                enqueued.extend(crate::hooks::enqueue_after_hooks_on_tx(
                    &tx,
                    &updated.collection,
                    crate::hooks::HookEvent::AfterDelete,
                    &updated,
                    Some(&before_snapshot),
                    ctx,
                )?);
            }
        }
        tx.commit()?;
        drop(conn);
        self.notify_change_seq(last_seq);
        self.notify_outbox_invocations(&enqueued);
        Ok((updated, enqueued))
    }

    /// Every revision of a top-level resource, newest first.
    pub fn revisions(&self, collection: &str, id: &str) -> Result<Vec<Revision>> {
        self.revisions_by_path(&format!("{collection}/{id}"))
    }

    /// Every revision of any top-level or nested resource by canonical `path`, newest first.
    pub fn revisions_by_path(&self, path: &str) -> Result<Vec<Revision>> {
        let parsed = crate::paths::parse_resource_path(path)?;
        self.collection(&parsed.collection)?;
        let canonical = parsed.full_path();
        let conn = self.conn();
        get_row_by_path(&conn, &canonical)?;
        let mut stmt = conn.prepare(
            "SELECT revision, op, actor, snapshot, time FROM changes
             WHERE path = ?1
               AND seq >= COALESCE(
                   (SELECT MAX(seq) FROM changes WHERE path = ?1 AND op = 'create'),
                   0
               )
             ORDER BY revision DESC, seq DESC",
        )?;
        let rows = stmt.query_map(params![canonical], |r| {
            let revision: i64 = r.get(0)?;
            let snapshot: String = r.get(3)?;
            Ok(Revision {
                path: format!("{canonical}/revisions/{revision}"),
                revision_id: revision.to_string(),
                op: r.get(1)?,
                actor: r.get(2)?,
                create_time: r.get(4)?,
                snapshot: serde_json::from_str(&snapshot).unwrap_or(Value::Null),
            })
        })?;
        rows.collect::<std::result::Result<_, _>>()
    }

    /// Links two existing resources (top-level or nested) with a relationship name, such as `paid_by`.
    pub fn link(&self, from_path: &str, rel: &str, to_path: &str, actor: &str) -> Result<()> {
        filter::check_path(rel)?;
        let conn = self.conn();
        for path in [from_path, to_path] {
            let parsed = crate::paths::parse_resource_path(path)?;
            get_row_by_path(&conn, &parsed.full_path())?;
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
        crate::paths::parse_resource_path(from_path)?;
        crate::paths::parse_resource_path(to_path)?;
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
                path: String,
                undelete: bool,
                patch: Option<Map<String, Value>>,
            },
            Delete {
                path: String,
            },
        }

        let actions = {
            let conn = self.conn();
            let affected: Vec<(String, String, i64)> = match &since_canonical {
                Some(ts) => {
                    let mut stmt = conn.prepare(
                        "SELECT collection, path, MIN(seq) AS min_seq
                         FROM changes
                         WHERE actor = ?1 AND time >= ?2 AND path != ''
                         GROUP BY path
                         ORDER BY MAX(seq) DESC, path ASC",
                    )?;
                    let rows = stmt.query_map(params![app_actor, ts], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })?;
                    rows.collect::<std::result::Result<_, _>>()?
                }
                None => {
                    let mut stmt = conn.prepare(
                        "SELECT collection, path, MIN(seq) AS min_seq
                         FROM changes
                         WHERE actor = ?1 AND path != ''
                         GROUP BY path
                         ORDER BY MAX(seq) DESC, path ASC",
                    )?;
                    let rows = stmt.query_map(params![app_actor], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })?;
                    rows.collect::<std::result::Result<_, _>>()?
                }
            };

            let mut plan = Vec::new();
            for (collection, path, min_seq) in affected {
                if collection != "users" && !collection_exists_conn(&conn, &collection)? {
                    continue;
                }
                let Some(current) = conn
                    .query_row(
                        "SELECT collection, parent, id, owner, data, revision, create_time, update_time, delete_time, created_by
                         FROM records WHERE path = ?1",
                        params![path],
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
                         WHERE path = ?1 AND seq < ?2
                         ORDER BY seq DESC
                         LIMIT 1",
                        params![path, min_seq],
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
                                plan.push(UndoAction::Delete { path });
                            }
                        } else {
                            let need_undelete = current.delete_time.is_some();
                            let mut patch = diff_merge_patch(&current.data, &snap);
                            if current.owner != prior_owner {
                                patch.insert("owner".into(), Value::String(prior_owner));
                            }
                            if need_undelete || !patch.is_empty() {
                                plan.push(UndoAction::Restore {
                                    path,
                                    undelete: need_undelete,
                                    patch: (!patch.is_empty()).then_some(patch),
                                });
                            }
                        }
                    }
                    None => {
                        if current.delete_time.is_none() {
                            plan.push(UndoAction::Delete { path });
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
                    path,
                    undelete,
                    patch,
                } => {
                    if !dry_run {
                        if undelete {
                            self.undelete_by_path(&path, None, actor)?;
                        }
                        if let Some(p) = patch {
                            self.update_by_path(&path, Value::Object(p), None, actor)?;
                        }
                    }
                    report.restored += 1;
                    report.records.push(path);
                }
                UndoAction::Delete { path } => {
                    if !dry_run {
                        self.delete_by_path(&path, None, true, actor)?;
                    }
                    report.deleted += 1;
                    report.records.push(path);
                }
            }
        }

        Ok(report)
    }
}

/// Computes a JSON Merge Patch (RFC 7396) transforming `current` into `target`,
/// explicitly nulling out keys that must be removed.
pub(crate) fn diff_merge_patch(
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

/// Separates `owner` from the type's fields and validates `owner`.
fn extract_owner_and_data(body: Value, default_owner: &str) -> Result<(String, Map<String, Value>)> {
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
    Ok((owner, data))
}

/// Separates `owner` from the type's fields, applies create-time defaults, and validates.
fn split_body_for_create(
    coll: &Collection,
    body: Value,
    default_owner: &str,
    now: &str,
) -> Result<(String, Map<String, Value>)> {
    let (owner, mut data) = extract_owner_and_data(body, default_owner)?;
    coll.apply_defaults_at(&mut data, now);
    coll.validate(&mut data)?;
    Ok((owner, data))
}

/// Separates `owner` from the type's fields and validates an update candidate against
/// `existing` (enforcing `immutable` fields without applying create-time defaults).
fn split_body_for_update(
    coll: &Collection,
    existing: &Map<String, Value>,
    body: Value,
    default_owner: &str,
) -> Result<(String, Map<String, Value>)> {
    let (owner, mut data) = extract_owner_and_data(body, default_owner)?;
    coll.validate_update(existing, &mut data)?;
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

fn row_to_collection(r: &SqlRow) -> Result<Result<Collection>> {
    let fields_raw: String = r.get(5)?;
    let fields = match serde_json::from_str(&fields_raw) {
        Ok(f) => f,
        Err(e) => {
            return Ok(Err(Error::Internal(format!(
                "stored collection fields are invalid JSON: {e}"
            ))))
        }
    };
    let policy_raw: Option<String> = r.get(6)?;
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
    let parent: Option<String> = r.get::<Option<String>>(1)?.filter(|s| !s.is_empty());
    Ok(Ok(Collection {
        name: r.get(0)?,
        parent,
        type_name: r.get(2)?,
        id_prefix: r.get(3)?,
        description: r.get(4)?,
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
        "SELECT name, parent, type_name, id_prefix, description, fields, policy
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
            "id" | "path" | "owner" | "created_by" | "create_time" | "update_time"
            | "delete_time" => path.to_string(),
            "parent" => "NULLIF(parent, '')".to_string(),
            _ => format!("json_extract(data, '$.{}')", segments.join(".")),
        })
    }

    fn field_sql(&self, path: &str) -> Result<filter::FieldSql> {
        let segments = filter::check_path(path)?;
        Ok(match path {
            "id" | "path" | "owner" | "created_by" | "create_time" | "update_time"
            | "delete_time" => filter::FieldSql::Column(path.to_string()),
            "parent" => filter::FieldSql::Column("NULLIF(parent, '')".to_string()),
            _ => filter::FieldSql::Json {
                col: "data".to_string(),
                json_path: format!("$.{}", segments.join(".")),
            },
        })
    }
}

pub(crate) fn get_row(conn: &Connection, collection: &str, id: &str) -> Result<Resource> {
    conn.query_row(
        "SELECT collection, parent, id, owner, data, revision, create_time, update_time, delete_time, created_by
         FROM records WHERE collection = ?1 AND parent = '' AND id = ?2",
        params![collection, id],
        row_to_resource,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("{collection}/{id} not found")))?
}

pub(crate) fn get_row_by_path(conn: &Connection, path: &str) -> Result<Resource> {
    conn.query_row(
        "SELECT collection, parent, id, owner, data, revision, create_time, update_time, delete_time, created_by
         FROM records WHERE path = ?1",
        params![path],
        row_to_resource,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("{path} not found")))?
}

pub(crate) fn row_to_resource_pub(r: &SqlRow) -> Result<Result<Resource>> {
    row_to_resource(r)
}

fn row_to_resource(r: &SqlRow) -> Result<Result<Resource>> {
    let data: String = r.get(4)?;
    let data = match serde_json::from_str::<Value>(&data) {
        Ok(Value::Object(m)) => m,
        _ => {
            return Ok(Err(Error::Internal(
                "stored record is not a JSON object".into(),
            )))
        }
    };
    let created_by: Option<String> = r.get(9).unwrap_or(None);
    Ok(Ok(Resource {
        collection: r.get(0)?,
        parent: r.get(1)?,
        id: r.get(2)?,
        owner: r.get(3)?,
        data,
        revision: r.get(5)?,
        created_by,
        create_time: r.get(6)?,
        update_time: r.get(7)?,
        delete_time: r.get(8)?,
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
    let full_path = res.path();
    conn.execute(
        "INSERT INTO changes (collection, parent, id, path, revision, op, actor, person, patch, snapshot, time)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            res.collection,
            res.parent,
            res.id,
            full_path,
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
    if res.delete_time.is_some() {
        conn.execute("DELETE FROM record_embeddings WHERE path = ?1", params![res.path()])?;
    }
    crate::search::sync_record_conn(conn, res)?;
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
    create_in_parent_on_tx(tx, collection, "", id, body, actor, person)
}

pub(crate) fn create_in_parent_on_tx(
    tx: &Connection,
    collection: &str,
    parent: &str,
    id: Option<&str>,
    body: Value,
    actor: &str,
    person: Option<&str>,
) -> Result<Resource> {
    let coll = collection_for_conn(tx, collection)?;
    let canonical_parent =
        crate::paths::validate_parent_for_collection(parent, coll.parent.as_deref())?;
    let id = match id {
        Some(id) => {
            ids::validate(id)?;
            id.to_string()
        }
        None => ids::generate(&coll.id_prefix),
    };
    let default_owner = if canonical_parent.is_empty() {
        "household".to_string()
    } else {
        let parent_rec = get_row_by_path(tx, &canonical_parent)?;
        if parent_rec.delete_time.is_some() {
            return Err(Error::NotFound(format!("{canonical_parent} not found")));
        }
        parent_rec.owner
    };
    let now = timefmt::now();
    let (owner, data) = split_body_for_create(&coll, body, &default_owner, &now)?;
    let created_by = Some(person.unwrap_or(actor).to_string());
    let res = Resource {
        collection: coll.name.clone(),
        parent: canonical_parent,
        id,
        owner,
        data,
        revision: 1,
        created_by,
        create_time: now.clone(),
        update_time: now,
        delete_time: None,
    };
    let full_path = res.path();
    let exists: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM records WHERE path = ?1",
            params![full_path],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_some() {
        return Err(Error::AlreadyExists(format!("{full_path} already exists")));
    }
    tx.execute(
        "INSERT INTO records (collection, parent, id, path, owner, data, revision, create_time, update_time, created_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            res.collection,
            res.parent,
            res.id,
            full_path,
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

pub(crate) fn update_by_path_on_tx(
    tx: &Connection,
    path: &str,
    patch: Value,
    if_match: Option<&str>,
    actor: &str,
    person: Option<&str>,
) -> Result<Resource> {
    let parsed = crate::paths::parse_resource_path(path)?;
    let coll = collection_for_conn(tx, &parsed.collection)?;
    let canonical = parsed.full_path();
    let current = get_row_by_path(tx, &canonical)?;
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
    let (owner, data) = split_body_for_update(&coll, &current.data, merged, &current.owner)?;

    let updated = Resource {
        owner,
        data,
        revision: current.revision + 1,
        update_time: timefmt::now(),
        ..current
    };
    tx.execute(
        "UPDATE records SET owner = ?2, data = ?3, revision = ?4, update_time = ?5
         WHERE path = ?1",
        params![
            canonical,
            updated.owner,
            Value::Object(updated.data.clone()).to_string(),
            updated.revision,
            updated.update_time
        ],
    )?;
    log_change(tx, &updated, "update", actor, person, Some(&patch))?;
    Ok(updated)
}

pub(crate) fn set_deleted_by_path_on_tx(
    tx: &Connection,
    path: &str,
    if_match: Option<&str>,
    actor: &str,
    person: Option<&str>,
    deleted: bool,
    force: bool,
) -> Result<Resource> {
    let parsed = crate::paths::parse_resource_path(path)?;
    let coll = collection_for_conn(tx, &parsed.collection)?;
    let canonical = parsed.full_path();
    let current = get_row_by_path(tx, &canonical)?;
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
    let now = timefmt::now();
    if deleted {
        let glob = format!("{canonical}/*");
        let live_children: Vec<Resource> = {
            let mut stmt = tx.prepare(
                "SELECT collection, parent, id, owner, data, revision, create_time, update_time, delete_time, created_by
                 FROM records
                 WHERE (parent = ?1 OR parent GLOB ?2) AND delete_time IS NULL
                 ORDER BY length(path) DESC, path ASC",
            )?;
            let rows = stmt.query_map(params![canonical, glob], row_to_resource)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r??);
            }
            out
        };
        if !live_children.is_empty() && !force {
            return Err(Error::Problem {
                status: 409,
                title: "Conflict".into(),
                detail: format!(
                    "{} has {} live child resource(s); pass force=true to cascade delete",
                    current.path(),
                    live_children.len()
                ),
                field_errors: None,
            });
        }
        for child in live_children {
            let child_path = child.path();
            let child_updated = Resource {
                revision: child.revision + 1,
                update_time: now.clone(),
                delete_time: Some(now.clone()),
                ..child
            };
            tx.execute(
                "UPDATE records SET revision = ?2, update_time = ?3, delete_time = ?4
                 WHERE path = ?1",
                params![
                    child_path,
                    child_updated.revision,
                    child_updated.update_time,
                    child_updated.delete_time
                ],
            )?;
            log_change(tx, &child_updated, "delete", actor, person, None)?;
        }
    } else if !current.parent.is_empty() {
        let parent_rec = get_row_by_path(tx, &current.parent)?;
        if parent_rec.delete_time.is_some() {
            return Err(Error::FailedPrecondition(format!(
                "cannot undelete {} while parent {} is deleted",
                current.path(),
                current.parent
            )));
        }
    }
    let mut data = current.data.clone();
    if !deleted {
        coll.validate(&mut data)?;
    }
    let updated = Resource {
        data,
        revision: current.revision + 1,
        update_time: now.clone(),
        delete_time: deleted.then_some(now),
        ..current
    };
    tx.execute(
        "UPDATE records SET data = ?2, revision = ?3, update_time = ?4, delete_time = ?5
         WHERE path = ?1",
        params![
            canonical,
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
        let parsed = crate::paths::parse_resource_path(path)?;
        get_row_by_path(tx, &parsed.full_path())?;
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
    crate::paths::parse_resource_path(from_path)?;
    crate::paths::parse_resource_path(to_path)?;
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
    if let Some(parent_key) = norm.parent.as_deref() {
        if parent_key == norm.name {
            return Err(Error::invalid(format!(
                "collection \"{}\" cannot be its own parent",
                norm.name
            )));
        }
        let parent_ok = parent_key == "users" || collection_exists_conn(tx, parent_key)?;
        if !parent_ok {
            return Err(Error::invalid(format!(
                "collection \"{}\" references unknown parent collection \"{parent_key}\"",
                norm.name
            )));
        }
    }
    for target in schema::reference_targets(&norm) {
        let ok = target == "users"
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
        "INSERT INTO collections (name, parent, type_name, id_prefix, description, fields, policy, created_by, create_time, update_time)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            norm.name,
            norm.parent,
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
    let existing = get_collection_conn(tx, &spec.name)?;
    let mut merged = spec.clone();
    if merged.parent.is_none() {
        merged.parent = existing.parent.clone();
    } else if merged.parent != existing.parent {
        return Err(Error::invalid(
            "cannot change a collection's parent after creation",
        ));
    }
    if merged.id_prefix.is_empty() {
        merged.id_prefix = existing.id_prefix;
    }
    if merged.type_name.is_empty() {
        merged.type_name = existing.type_name;
    }
    let updated = schema::normalize_collection_spec(&merged)?;
    for target in schema::reference_targets(&updated) {
        let ok = target == "users"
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

fn delete_collection_subtree_on_tx(
    tx: &Connection,
    name: &str,
    force: bool,
) -> Result<(Vec<String>, i64)> {
    if name == "users" {
        return Err(Error::FailedPrecondition(
            "the built-in \"users\" collection cannot be deleted".into(),
        ));
    }
    if !collection_exists_conn(tx, name)? {
        return Err(Error::NotFound(format!("no collection named \"{name}\"")));
    }

    let all: Vec<Collection> = {
        let mut stmt = tx.prepare(
            "SELECT name, parent, type_name, id_prefix, description, fields, policy
             FROM collections ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], row_to_collection)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        out
    };

    let prefix = format!("{name}/");
    let mut subtree: Vec<Collection> = all
        .iter()
        .filter(|c| c.name == name || c.name.starts_with(&prefix))
        .cloned()
        .collect();
    let subtree_names: HashSet<&str> = subtree.iter().map(|c| c.name.as_str()).collect();

    if subtree.len() > 1 && !force {
        let child_names: Vec<&str> = subtree
            .iter()
            .filter(|c| c.name != name)
            .map(|c| c.name.as_str())
            .collect();
        return Err(Error::FailedPrecondition(format!(
            "collection \"{name}\" still has child collection(s): {}",
            child_names.join(", ")
        )));
    }

    // Refuse if any collection outside the deleted subtree references a collection inside it.
    for other in &all {
        if subtree_names.contains(other.name.as_str()) {
            continue;
        }
        for target in schema::reference_targets(other) {
            if subtree_names.contains(target) {
                return Err(Error::FailedPrecondition(format!(
                    "collection \"{target}\" is still referenced by \"{}\"",
                    other.name
                )));
            }
        }
    }

    // Order deepest children first so descendant records/schemas are removed bottom-up.
    subtree.sort_by(|a, b| b.depth().cmp(&a.depth()).then_with(|| a.name.cmp(&b.name)));

    if !force {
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
    let mut last_seq = 0i64;
    let now = timefmt::now();
    let mut deleted_names = Vec::with_capacity(subtree.len());
    for coll in &subtree {
        if force {
            let live_rows: Vec<Resource> = {
                let mut stmt = tx.prepare(
                    "SELECT collection, parent, id, owner, data, revision, create_time, update_time, delete_time, created_by
                     FROM records WHERE collection = ?1 AND delete_time IS NULL ORDER BY path ASC",
                )?;
                let rows = stmt.query_map(params![coll.name], row_to_resource)?;
                let mut out = Vec::new();
                for row in rows {
                    out.push(row??);
                }
                out
            };
            for mut rec in live_rows {
                rec.revision += 1;
                rec.update_time = now.clone();
                rec.delete_time = Some(now.clone());
                let seq = log_change(tx, &rec, "delete", "system", None, None)?;
                if seq > last_seq {
                    last_seq = seq;
                }
            }
        }
        tx.execute(
            "DELETE FROM links
             WHERE from_path IN (SELECT path FROM records WHERE collection = ?1)
                OR to_path IN (SELECT path FROM records WHERE collection = ?1)",
            params![coll.name],
        )?;
        tx.execute("DELETE FROM records WHERE collection = ?1", params![coll.name])?;
        tx.execute(
            "DELETE FROM record_embeddings WHERE collection = ?1",
            params![coll.name],
        )?;
        crate::grants::delete_grants_for_collection_conn(tx, &coll.name)?;
        crate::search::remove_collection_conn(tx, &coll.name)?;
        tx.execute("DELETE FROM collections WHERE name = ?1", params![coll.name])?;
        deleted_names.push(coll.name.clone());
    }
    Ok((deleted_names, last_seq))
}

pub(crate) fn delete_collection_on_tx(tx: &Connection, name: &str, force: bool) -> Result<()> {
    let _ = delete_collection_subtree_on_tx(tx, name, force)?;
    Ok(())
}

/// Migrates legacy `record_embeddings` tables (without `chunk_index` / `vector_blob`)
/// into the chunked binary-BLOB schema in place, converting any stored JSON vectors.
fn migrate_record_embeddings_conn(conn: &Connection) -> Result<()> {
    let has_chunk: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('record_embeddings') WHERE name = 'chunk_index'")?
        .exists([])?;
    let has_blob: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('record_embeddings') WHERE name = 'vector_blob'")?
        .exists([])?;
    if has_chunk && has_blob {
        return Ok(());
    }
    let existing: Vec<(String, String, String, String, String, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT path, collection, owner, model_id, text_hash, vector_json, update_time
             FROM record_embeddings",
        )?;
        stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?
    };
    conn.execute_batch(
        "DROP TABLE record_embeddings;
         CREATE TABLE record_embeddings (
             path        TEXT NOT NULL,
             collection  TEXT NOT NULL,
             owner       TEXT NOT NULL,
             model_id    TEXT NOT NULL,
             chunk_index INTEGER NOT NULL DEFAULT 0,
             text_hash   TEXT NOT NULL,
             vector_blob BLOB,
             vector_json TEXT NOT NULL DEFAULT '',
             update_time TEXT NOT NULL,
             PRIMARY KEY (path, model_id, chunk_index)
         );
         CREATE INDEX IF NOT EXISTS record_embeddings_by_coll ON record_embeddings (collection, model_id);
         CREATE INDEX IF NOT EXISTS record_embeddings_by_path ON record_embeddings (path, model_id);",
    )?;
    for (path, collection, owner, model_id, text_hash, vector_json, update_time) in existing {
        let blob = serde_json::from_str::<Vec<f32>>(&vector_json)
            .ok()
            .map(|v| encode_vector_blob(&v));
        conn.execute(
            "INSERT OR REPLACE INTO record_embeddings
             (path, collection, owner, model_id, chunk_index, text_hash, vector_blob, vector_json, update_time)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, '', ?7)",
            params![path, collection, owner, model_id, text_hash, blob, update_time],
        )?;
    }
    Ok(())
}

/// Encodes an `f32` embedding vector as compact little-endian raw bytes.
pub fn encode_vector_blob(vector: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vector.len() * 4);
    for &x in vector {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

/// Decodes a compact little-endian `f32` byte slice back into an embedding vector.
pub fn decode_vector_blob(bytes: &[u8]) -> Option<Vec<f32>> {
    let (chunks, remainder) = bytes.as_chunks::<4>();
    if bytes.is_empty() || !remainder.is_empty() {
        return None;
    }
    Some(chunks.iter().copied().map(f32::from_le_bytes).collect())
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
    rrf_fuse_scored(fts_paths, semantic_paths)
        .into_iter()
        .map(|(p, _, _)| p)
        .collect()
}

/// Reciprocal Rank Fusion returning `(path, normalized_score_0_to_1, match_source)`.
pub fn rrf_fuse_scored(
    fts_paths: &[String],
    semantic_paths: &[String],
) -> Vec<(String, f64, &'static str)> {
    const K: f64 = 60.0;
    let mut scores: HashMap<String, (f64, bool, bool)> = HashMap::new();
    for (rank, path) in fts_paths.iter().enumerate() {
        let entry = scores.entry(path.clone()).or_insert((0.0, false, false));
        entry.0 += 1.0 / (K + (rank as f64) + 1.0);
        entry.1 = true;
    }
    for (rank, path) in semantic_paths.iter().enumerate() {
        let entry = scores.entry(path.clone()).or_insert((0.0, false, false));
        entry.0 += 1.0 / (K + (rank as f64) + 1.0);
        entry.2 = true;
    }
    // Maximum theoretical score when ranked #1 in both lists: 2 / (K + 1).
    let max_possible = match (!fts_paths.is_empty(), !semantic_paths.is_empty()) {
        (true, true) => 2.0 / (K + 1.0),
        _ => 1.0 / (K + 1.0),
    };
    let mut ranked: Vec<(String, f64, &'static str)> = scores
        .into_iter()
        .map(|(p, (raw, in_fts, in_sem))| {
            let source = match (in_fts, in_sem) {
                (true, true) => "hybrid",
                (true, false) => "fts",
                _ => "semantic",
            };
            let norm = (raw / max_possible).clamp(0.0, 1.0);
            (p, norm, source)
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    ranked
}

impl Store {
    /// Stores or updates chunk 0 of a record's embedding vector (compact binary BLOB).
    pub fn upsert_record_embedding(
        &self,
        path: &str,
        collection: &str,
        owner: &str,
        model_id: &str,
        text_hash: &str,
        vector: &[f32],
    ) -> Result<()> {
        self.replace_record_embeddings(path, collection, owner, model_id, text_hash, &[vector.to_vec()])
    }

    /// Atomically replaces all embedding chunks for `(path, model_id)` using packed `f32` BLOBs.
    pub fn replace_record_embeddings(
        &self,
        path: &str,
        collection: &str,
        owner: &str,
        model_id: &str,
        text_hash: &str,
        vectors: &[Vec<f32>],
    ) -> Result<()> {
        let now = timefmt::now();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM record_embeddings WHERE path = ?1 AND model_id = ?2",
            params![path, model_id],
        )?;
        for (idx, vector) in vectors.iter().enumerate() {
            let blob = encode_vector_blob(vector);
            tx.execute(
                "INSERT INTO record_embeddings
                 (path, collection, owner, model_id, chunk_index, text_hash, vector_blob, vector_json, update_time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', ?8)",
                params![path, collection, owner, model_id, idx as i64, text_hash, &blob, &now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Returns the stored `text_hash` for `(path, model_id)` chunk 0 if already indexed.
    pub fn record_embedding_hash(&self, path: &str, model_id: &str) -> Result<Option<String>> {
        let hash: Option<String> = self
            .conn()
            .query_row(
                "SELECT text_hash FROM record_embeddings WHERE path = ?1 AND model_id = ?2 AND chunk_index = 0",
                params![path, model_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(hash)
    }

    /// Deletes all stored embeddings for a record across all models.
    pub fn delete_record_embeddings(&self, path: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM record_embeddings WHERE path = ?1", params![path])?;
        Ok(())
    }

    /// Lists canonical `path` for all live records (top-level and nested, optionally scoped to one collection).
    pub fn list_live_record_paths(&self, collection: Option<&str>) -> Result<Vec<String>> {
        let conn = self.conn();
        if let Some(c) = collection {
            let mut stmt = conn.prepare(
                "SELECT path FROM records WHERE collection = ?1 AND delete_time IS NULL ORDER BY update_time DESC",
            )?;
            let rows = stmt
                .query_map(params![c], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        } else {
            let mut stmt = conn.prepare(
                "SELECT path FROM records WHERE delete_time IS NULL ORDER BY update_time DESC",
            )?;
            let rows = stmt
                .query_map([], |r| r.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        }
    }

    /// Returns paths ranked by max chunk cosine similarity across one or more collections.
    /// Does NOT pre-drop by `owner` so Permissions v2 grants are evaluated cleanly by callers.
    pub fn semantic_search_collections(
        &self,
        collections: &[String],
        model_id: &str,
        query_vec: &[f32],
        limit: usize,
    ) -> Result<Vec<(String, f32)>> {
        if collections.is_empty() || query_vec.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let marks = vec!["?"; collections.len()].join(", ");
        let sql = format!(
            "SELECT path, vector_blob, vector_json
             FROM record_embeddings
             WHERE collection IN ({marks}) AND model_id = ?"
        );
        let mut values: Vec<SqlValue> = collections.iter().cloned().map(SqlValue::Text).collect();
        values.push(SqlValue::Text(model_id.to_string()));

        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), |r| {
            Ok((
                r.get::<String>(0)?,
                r.get::<Option<Vec<u8>>>(1)?,
                r.get::<String>(2)?,
            ))
        })?;
        let mut best_by_path: HashMap<String, f32> = HashMap::new();
        for row in rows {
            let (path, vec_blob, vec_json) = row?;
            let decoded = vec_blob
                .as_deref()
                .and_then(decode_vector_blob)
                .or_else(|| {
                    if vec_json.is_empty() {
                        None
                    } else {
                        serde_json::from_str::<Vec<f32>>(&vec_json).ok()
                    }
                });
            if let Some(vec) = decoded {
                let sim = cosine_similarity(query_vec, &vec);
                if sim > 0.05 {
                    best_by_path
                        .entry(path)
                        .and_modify(|prev| {
                            if sim > *prev {
                                *prev = sim;
                            }
                        })
                        .or_insert(sim);
                }
            }
        }
        let mut scored: Vec<(String, f32)> = best_by_path.into_iter().collect();
        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        scored.truncate(limit);
        Ok(scored)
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
            "SELECT path, owner, vector_blob, vector_json FROM record_embeddings WHERE collection = ?1 AND model_id = ?2",
        )?;
        let rows = stmt.query_map(params![collection, model_id], |r| {
            Ok((
                r.get::<String>(0)?,
                r.get::<String>(1)?,
                r.get::<Option<Vec<u8>>>(2)?,
                r.get::<String>(3)?,
            ))
        })?;
        let mut best_by_path: HashMap<String, f32> = HashMap::new();
        for row in rows {
            let (path, owner, vec_blob, vec_json) = row?;
            if let Some(allowed) = owners {
                if !allowed.iter().any(|o| o == &owner) {
                    continue;
                }
            }
            let decoded = vec_blob
                .as_deref()
                .and_then(decode_vector_blob)
                .or_else(|| {
                    if vec_json.is_empty() {
                        None
                    } else {
                        serde_json::from_str::<Vec<f32>>(&vec_json).ok()
                    }
                });
            if let Some(vec) = decoded {
                let sim = cosine_similarity(query_vec, &vec);
                if sim > 0.05 {
                    best_by_path
                        .entry(path)
                        .and_modify(|prev| {
                            if sim > *prev {
                                *prev = sim;
                            }
                        })
                        .or_insert(sim);
                }
            }
        }
        let mut scored: Vec<(String, f32)> = best_by_path.into_iter().collect();
        scored.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        scored.truncate(limit);
        Ok(scored)
    }
}

impl Store {
    /// How many live records a collection holds.
    pub fn count(&self, collection: &str) -> Result<i64> {
        self.collection(collection)?;
        self.conn().query_row(
            "SELECT COUNT(*) FROM records WHERE collection = ?1 AND delete_time IS NULL",
            params![collection],
            |r| r.get(0),
        )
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
    fn the_last_superuser_stays() {
        let store = Store::open_in_memory().unwrap();
        let su1 = store
            .create_superuser("alex@example.com", "password123", Some("Alex"), "setup")
            .unwrap();
        assert!(store.delete_superuser(&su1.id, &su1.path).is_err());
        let su2 = store
            .create_superuser("sam@example.com", "password123", Some("Sam"), &su1.path)
            .unwrap();
        store.delete_superuser(&su1.id, &su2.path).unwrap();
        assert!(store.delete_superuser(&su2.id, &su2.path).is_err());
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
    fn fresh_store_starts_with_only_users() {
        let store = Store::open_in_memory().unwrap();
        let colls = store.collections().unwrap();
        assert_eq!(colls.len(), 1);
        assert_eq!(colls[0].name, "users");
        assert!(store.collection("users").is_ok());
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
            store.register_collection(&bad_ref, "users/alex"),
            Err(Error::InvalidArgument(_))
        ));

        // Register custom `recipes` collection with nested Object, Array<Object>, Reference to users/blobs/self
        let recipes_spec: Collection = serde_json::from_value(json!({
            "name": "recipes",
            "type_name": "recipe",
            "description": "Family recipes",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "author", "kind": "reference", "collection": "users"},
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
            .register_collection(&recipes_spec, "users/alex")
            .unwrap();
        assert_eq!(registered.id_prefix, "re");
        assert_eq!(registered.description, "Family recipes");

        // Duplicate registration fails with AlreadyExists
        assert!(matches!(
            store.register_collection(&recipes_spec, "users/alex"),
            Err(Error::AlreadyExists(_))
        ));

        // Now meal_plans referencing recipes succeeds
        store
            .register_collection(&bad_ref, "users/alex")
            .unwrap();
        let names: Vec<String> = store
            .collections()
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["users", "meal_plans", "recipes"]);

        // Full CRUD + CEL filter on nested object field + ETag + delete/undelete + revisions + changes
        let created = store
            .create(
                "recipes",
                None,
                json!({
                    "title": "Chili",
                    "author": "users/alex",
                    "photo": "blobs/b1",
                    "meta": {
                        "cost": {"amount": 22.5, "currency_code": "USD"},
                        "cooked_time": "2026-10-09T10:30:00-07:00"
                    },
                    "ingredients": [{"item": "beans", "qty": "2 cans"}]
                }),
                "users/alex",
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
                "users/alex",
            )
            .unwrap();
        assert_eq!(updated.data["title"], "Spicy Chili");
        assert_eq!(updated.etag(), "\"r2\"");

        store
            .delete("recipes", &created.id, Some("\"r2\""), "users/alex")
            .unwrap();
        store
            .undelete("recipes", &created.id, None, "users/alex")
            .unwrap();
        assert_eq!(store.revisions("recipes", &created.id).unwrap().len(), 4);
        assert!(store.changes_after(0, 50).unwrap().len() >= 4);

        // Update collection schema to add an optional field
        let mut evolved = registered.clone();
        evolved.description = "Updated recipes".into();
        evolved.fields.push(schema::Field {
            description: "Number of servings".into(),
            ..schema::Field::new("servings", schema::Kind::number())
        });
        let evolved = store.update_collection(&evolved, "users/alex").unwrap();
        assert_eq!(evolved.description, "Updated recipes");
        assert_eq!(evolved.id_prefix, "re");
        store
            .update(
                "recipes",
                &created.id,
                json!({"servings": 6}),
                None,
                "users/alex",
            )
            .unwrap();

        // Refuses deleting users
        assert!(matches!(
            store.delete_collection("users"),
            Err(Error::FailedPrecondition(_))
        ));
        assert!(matches!(
            store.delete_collection_force("users", true),
            Err(Error::FailedPrecondition(_))
        ));

        // Refuses deleting collection with live records or incoming references
        assert!(matches!(
            store.delete_collection("recipes"),
            Err(Error::FailedPrecondition(_))
        ));
        store
            .delete("recipes", &created.id, None, "users/alex")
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
            .register_collection(&new_recipes, "users/alex")
            .unwrap();
        assert!(matches!(
            store.undelete("recipes", &created.id, None, "users/alex"),
            Err(Error::NotFound(_))
        ));
        let recreated = store
            .create("recipes", Some(&created.id), json!({"rating": 5}), "users/alex")
            .unwrap();
        assert_eq!(recreated.id, created.id);
        assert_eq!(recreated.data["rating"], 5);

        // Undelete re-validates against the active schema (blocks resurrection after breaking update_collection)
        store
            .delete("recipes", &recreated.id, None, "users/alex")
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
        store.update_collection(&stricter, "users/alex").unwrap();
        assert!(matches!(
            store.undelete("recipes", &recreated.id, None, "users/alex"),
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
            .register_collections(&[recipes_v1, recipes_extra], "users/alex")
            .unwrap();

        store
            .create(
                "users",
                Some("alex"),
                json!({"display_name": "Alex"}),
                "users/alex",
            )
            .unwrap();
        store
            .create("recipes", Some("r1"), json!({"title": "Pasta"}), "users/alex")
            .unwrap();
        store
            .update(
                "recipes",
                "r1",
                json!({"title": "Pesto"}),
                None,
                "users/alex",
            )
            .unwrap();
        store
            .create(
                "recipes_extra",
                Some("x1"),
                json!({"note": "Keep me"}),
                "users/alex",
            )
            .unwrap();

        // Links involving `recipes/r1` and unrelated `recipes_extra/x1` (shared prefix)
        store
            .link("recipes/r1", "made_by", "users/alex", "users/alex")
            .unwrap();
        store
            .link("users/alex", "faves", "recipes/r1", "users/alex")
            .unwrap();
        store
            .link("recipes/r1", "related", "recipes_extra/x1", "users/alex")
            .unwrap();
        store
            .link("users/alex", "owns", "recipes_extra/x1", "users/alex")
            .unwrap();
        store
            .link("recipes_extra/x1", "authored_by", "users/alex", "users/alex")
            .unwrap();

        store.delete("recipes", "r1", None, "users/alex").unwrap();
        store.delete_collection("recipes").unwrap();

        // Links touching `recipes/*` are gone; links on `recipes_extra/*` survive intact
        assert!(store.links("recipes/r1").unwrap().is_empty());
        let alex_links = store.links("users/alex").unwrap();
        assert_eq!(alex_links.len(), 2);
        assert!(alex_links.contains(&(
            "users/alex".into(),
            "owns".into(),
            "recipes_extra/x1".into()
        )));
        assert!(alex_links.contains(&(
            "recipes_extra/x1".into(),
            "authored_by".into(),
            "users/alex".into()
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
            .register_collection(&recipes_v2, "users/alex")
            .unwrap();
        let recreated = store
            .create("recipes", Some("r1"), json!({"rating": 5}), "users/alex")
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
            .update("recipes", "r1", json!({"rating": 4}), None, "users/alex")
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
        store.register_collection(&notes, "users/alex").unwrap();

        store
            .create("notes", Some("n2"), json!({"body": "two"}), "users/alex")
            .unwrap();
        store
            .create("notes", Some("n1"), json!({"body": "one"}), "users/alex")
            .unwrap();
        store
            .update(
                "notes",
                "n1",
                json!({"body": "one updated"}),
                None,
                "users/alex",
            )
            .unwrap();
        store
            .create("notes", Some("n3"), json!({"body": "three"}), "users/alex")
            .unwrap();
        store.delete("notes", "n3", None, "users/alex").unwrap();
        store
            .link("notes/n1", "mentions", "notes/n2", "users/alex")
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
        store.register_collection(&notes, "users/alex").unwrap();
        store
            .create("notes", Some("n1"), json!({"body": "fresh"}), "users/alex")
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
            .register_collections(&[meals, groceries], "users/alex")
            .unwrap();
        store
            .create("meal_plans", Some("m1"), json!({"title": "Tacos"}), "users/alex")
            .unwrap();
        store
            .create("grocery_items", Some("g1"), json!({"name": "Salsa"}), "users/alex")
            .unwrap();
        store
            .create("grocery_items", Some("g2"), json!({"name": "Tortillas"}), "users/alex")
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
        store.register_collection(&notes, "users/alex").unwrap();

        // Household creates three records before the app runs.
        store
            .create(
                "notes",
                Some("n1"),
                json!({"title": "Grocery list", "pinned": true}),
                "users/alex",
            )
            .unwrap();
        store
            .create(
                "notes",
                Some("n2"),
                json!({"title": "Wi-Fi password", "tag": "home"}),
                "users/alex",
            )
            .unwrap();
        store
            .create(
                "notes",
                Some("n3"),
                json!({"title": "Untouched"}),
                "users/alex",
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
            .undo_app_changes("rogue", Some("not-a-timestamp"), true, "users/alex")
            .is_err());

        // Dry run previews exact counts without mutating DB or changes table.
        let change_count_before: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM changes", [], |r| r.get(0))
            .unwrap();
        let preview = store
            .undo_app_changes("rogue", None, true, "users/alex")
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
            .undo_app_changes("rogue", None, false, "users/alex")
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

        // Every undo mutation landed in `changes` under `users/alex`.
        assert_eq!(store.revisions("notes", "n1").unwrap()[0].actor, "users/alex");
        assert_eq!(store.revisions("notes", "n2").unwrap()[0].actor, "users/alex");
        assert_eq!(store.revisions("notes", "n4").unwrap()[0].actor, "users/alex");

        // Re-running undo is idempotent (nothing left to undo).
        let second = store
            .undo_app_changes("rogue", None, false, "users/alex")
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
        store.register_collection(&notes, "users/alex").unwrap();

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
            .undo_app_changes("bot", Some("2026-05-01T00:00:00Z"), false, "users/alex")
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
        store.register_collection(&docs, "users/alex").unwrap();
        store
            .create(
                "users",
                Some("alex"),
                json!({"display_name": "Alex"}),
                "system",
            )
            .unwrap();
        store
            .create(
                "users",
                Some("maya"),
                json!({"display_name": "Maya"}),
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
                "users/alex",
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
                "users/maya",
            )
            .unwrap();
        // Simulate a person-owned record to verify FTS5 owner scoping.
        store
            .conn()
            .execute(
                "UPDATE records SET owner = 'users/maya' WHERE collection = 'documents' AND id = 'd2'",
                [],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "UPDATE records_fts SET owner = 'users/maya' WHERE path = 'documents/d2'",
                [],
            )
            .unwrap();

        // FTS5 search matches extracted_text for household records and enforces owner scoping.
        let alex_hits = store
            .list(
                "documents",
                &ListParams {
                    owners: Some(vec!["household".into(), "users/alex".into()]),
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
                    owners: Some(vec!["household".into(), "users/alex".into()]),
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
                    owners: Some(vec!["household".into(), "users/alex".into()]),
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
                "users/alex",
            )
            .unwrap();
        let after_update = store
            .list(
                "documents",
                &ListParams {
                    owners: Some(vec!["household".into(), "users/alex".into()]),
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
                    owners: Some(vec!["household".into(), "users/alex".into()]),
                    search: Some("deductible".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(old_term.results.is_empty());

        // Soft-delete removes from search; undelete restores it.
        store.delete("documents", "d1", None, "users/alex").unwrap();
        let after_delete = store
            .list(
                "documents",
                &ListParams {
                    owners: Some(vec!["household".into(), "users/alex".into()]),
                    search: Some("umbrella".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(after_delete.results.is_empty());

        store.undelete("documents", "d1", None, "users/alex").unwrap();
        let after_undelete = store
            .list(
                "documents",
                &ListParams {
                    owners: Some(vec!["household".into(), "users/alex".into()]),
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
                "users/maya",
                "nomic-embed",
                "h3",
                &[1.0, 0.0, 0.0],
            )
            .unwrap();

        let owners = vec!["household".to_string(), "users/alex".to_string()];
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

    #[test]
    fn nested_collections_crud_kebab_case_users_parent_and_cascade_delete() {
        use crate::{Field, Kind};
        let store = Store::open_in_memory().unwrap();
        let user = store
            .create("users", Some("alex"), json!({ "display_name": "Alex" }), "users/alex")
            .unwrap();
        assert!(user.to_json().get("parent").is_none());

        // Register top-level + kebab-case nested + depth-3 + users child + duplicate leaf segments.
        store
            .register_collections(
                &[
                    Collection {
                        name: "projects".into(),
                        parent: None,
                        type_name: "project".into(),
                        id_prefix: "pr".into(),
                        description: "Projects".into(),
                        fields: vec![Field {
                            required: true,
                            ..Field::new("title", Kind::string())
                        }],
                        policy: None,
                    },
                    Collection {
                        name: "work-items".into(),
                        parent: Some("projects".into()),
                        type_name: "work-item".into(),
                        id_prefix: String::new(),
                        description: "Work items".into(),
                        fields: vec![Field {
                            required: true,
                            ..Field::new("title", Kind::string())
                        }],
                        policy: None,
                    },
                    Collection {
                        name: "projects/work-items/sub-tasks".into(),
                        parent: None, // inferred from parent-qualified name
                        type_name: "sub-task".into(),
                        id_prefix: "st".into(),
                        description: "Sub-tasks".into(),
                        fields: vec![Field {
                            required: true,
                            ..Field::new("title", Kind::string())
                        }],
                        policy: None,
                    },
                    Collection {
                        name: "posts".into(),
                        parent: None,
                        type_name: "post".into(),
                        id_prefix: "po".into(),
                        description: "Posts".into(),
                        fields: vec![Field {
                            required: true,
                            ..Field::new("title", Kind::string())
                        }],
                        policy: None,
                    },
                    Collection {
                        name: "comments".into(),
                        parent: Some("projects".into()),
                        type_name: "project-comment".into(),
                        id_prefix: "cm".into(),
                        description: "Project comments".into(),
                        fields: vec![Field {
                            required: true,
                            ..Field::new("body", Kind::string())
                        }],
                        policy: None,
                    },
                    Collection {
                        name: "comments".into(),
                        parent: Some("posts".into()),
                        type_name: "post-comment".into(),
                        id_prefix: "pc".into(),
                        description: "Post comments".into(),
                        fields: vec![Field {
                            required: true,
                            ..Field::new("body", Kind::string())
                        }],
                        policy: None,
                    },
                    Collection {
                        name: "notes".into(),
                        parent: Some("users".into()),
                        type_name: "user-note".into(),
                        id_prefix: "nt".into(),
                        description: "User notes".into(),
                        fields: vec![Field {
                            required: true,
                            ..Field::new("text", Kind::string())
                        }],
                        policy: None,
                    },
                ],
                "users/alex",
            )
            .unwrap();

        let wi = store.collection("projects/work-items").unwrap();
        assert_eq!(wi.parent.as_deref(), Some("projects"));
        assert_eq!(wi.segment(), "work-items");
        assert!(store.collection("projects/comments").is_ok());
        assert!(store.collection("posts/comments").is_ok());
        assert!(store.collection("users/notes").is_ok());

        // Immutable parent on schema update.
        let mut bad_update = wi.clone();
        bad_update.parent = Some("posts".into());
        assert!(matches!(
            store.update_collection(&bad_update, "users/alex"),
            Err(Error::InvalidArgument(_))
        ));

        // Create parent records with different owners + identical child IDs under different parents.
        let p1 = store
            .create(
                "projects",
                Some("p1"),
                json!({ "title": "Alpha", "owner": "users/alex" }),
                "users/alex",
            )
            .unwrap();
        let p2 = store
            .create(
                "projects",
                Some("p2"),
                json!({ "title": "Beta", "owner": "household" }),
                "users/alex",
            )
            .unwrap();

        let item1 = store
            .create_in_parent(
                "projects/work-items",
                &p1.path(),
                Some("item-1"),
                json!({ "title": "Wire roof" }),
                "users/alex",
            )
            .unwrap();
        assert_eq!(item1.parent, "projects/p1");
        assert_eq!(item1.path(), "projects/p1/work-items/item-1");
        assert_eq!(item1.owner, "users/alex", "should inherit parent owner");
        assert_eq!(item1.to_json()["parent"], "projects/p1");

        let item2 = store
            .create_in_parent(
                "projects/work-items",
                &p2.path(),
                Some("item-1"), // same ID under different parent!
                json!({ "title": "Paint fence" }),
                "users/alex",
            )
            .unwrap();
        assert_eq!(item2.path(), "projects/p2/work-items/item-1");
        assert_eq!(item2.owner, "household");

        let sub1 = store
            .create_in_parent(
                "projects/work-items/sub-tasks",
                &item1.path(),
                Some("s1"),
                json!({ "title": "Buy wire" }),
                "users/alex",
            )
            .unwrap();
        assert_eq!(sub1.path(), "projects/p1/work-items/item-1/sub-tasks/s1");
        assert_eq!(sub1.owner, "users/alex");

        // Built-in users parent record.
        let note = store
            .create_in_parent(
                "users/notes",
                "users/alex",
                Some("n1"),
                json!({ "text": "Personal note" }),
                "users/alex",
            )
            .unwrap();
        assert_eq!(note.path(), "users/alex/notes/n1");

        // AEP-159 wildcard listing across parents.
        let all_items = store
            .list(
                "projects/work-items",
                &ListParams {
                    parent: Some(
                        crate::paths::parse_collection_path("projects/-/work-items", true)
                            .unwrap()
                            .to_parent_query(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(all_items.results.len(), 2);

        let p1_items = store
            .list(
                "projects/work-items",
                &ListParams {
                    parent: Some(crate::paths::ParentQuery::Exact("projects/p1".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(p1_items.results.len(), 1);
        assert_eq!(p1_items.results[0].path(), "projects/p1/work-items/item-1");

        let all_subs = store
            .list(
                "projects/work-items/sub-tasks",
                &ListParams {
                    parent: Some(
                        crate::paths::parse_collection_path(
                            "projects/-/work-items/-/sub-tasks",
                            true,
                        )
                        .unwrap()
                        .to_parent_query(),
                    ),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(all_subs.results.len(), 1);

        // AEP-135 cascading delete: refused with 409 without force.
        let err = store
            .delete_by_path(&p1.path(), None, false, "users/alex")
            .unwrap_err();
        assert!(matches!(err, Error::Problem { status: 409, .. }));

        // Force delete soft-deletes descendants + parent atomically.
        store
            .delete_by_path(&p1.path(), None, true, "users/alex")
            .unwrap();
        assert!(store.get_by_path(&p1.path()).unwrap().delete_time.is_some());
        assert!(store.get_by_path(&item1.path()).unwrap().delete_time.is_some());
        assert!(store.get_by_path(&sub1.path()).unwrap().delete_time.is_some());

        // Undeleting a child while parent is still deleted is refused.
        let err = store
            .undelete_by_path(&item1.path(), None, "users/alex")
            .unwrap_err();
        assert!(matches!(err, Error::FailedPrecondition(_)));

        // Undeleting top-down succeeds.
        store
            .undelete_by_path(&p1.path(), None, "users/alex")
            .unwrap();
        store
            .undelete_by_path(&item1.path(), None, "users/alex")
            .unwrap();
        store
            .undelete_by_path(&sub1.path(), None, "users/alex")
            .unwrap();
        assert!(store.get_by_path(&sub1.path()).unwrap().delete_time.is_none());

        // Deleting a parent collection with child collections fails without force, succeeds with force.
        assert!(matches!(
            store.delete_collection_force("projects", false),
            Err(Error::FailedPrecondition(_))
        ));
        store.delete_collection_force("projects", true).unwrap();
        assert!(store.collection("projects").is_err());
        assert!(store.collection("projects/work-items").is_err());
        assert!(store.collection("projects/work-items/sub-tasks").is_err());
    }

    #[test]
    fn legacy_records_table_migrates_to_nested_schema() {
        let db_path = std::env::temp_dir().join(format!(
            "homestead-legacy-migration-{}.db",
            crate::ids::generate("db")
        ));
        let _ = std::fs::remove_file(&db_path);
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE collections (
                    name TEXT PRIMARY KEY,
                    type_name TEXT NOT NULL,
                    id_prefix TEXT NOT NULL,
                    description TEXT NOT NULL DEFAULT '',
                    fields TEXT NOT NULL,
                    policy TEXT,
                    created_by TEXT NOT NULL,
                    create_time TEXT NOT NULL,
                    update_time TEXT NOT NULL
                );
                CREATE TABLE records (
                    collection TEXT NOT NULL,
                    id TEXT NOT NULL,
                    owner TEXT NOT NULL,
                    data TEXT NOT NULL,
                    revision INTEGER NOT NULL,
                    create_time TEXT NOT NULL,
                    update_time TEXT NOT NULL,
                    delete_time TEXT,
                    created_by TEXT NOT NULL,
                    PRIMARY KEY (collection, id)
                );
                CREATE TABLE changes (
                    seq INTEGER PRIMARY KEY AUTOINCREMENT,
                    collection TEXT NOT NULL,
                    id TEXT NOT NULL,
                    revision INTEGER NOT NULL,
                    op TEXT NOT NULL,
                    actor TEXT NOT NULL,
                    person TEXT,
                    time TEXT NOT NULL,
                    patch TEXT,
                    snapshot TEXT NOT NULL
                );
                INSERT INTO collections VALUES (
                    'projects', 'project', 'pr', '', '[{\"name\":\"title\",\"kind\":\"string\",\"required\":true}]',
                    NULL, 'users/alex', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'
                );
                INSERT INTO records VALUES (
                    'projects', 'p1', 'household', '{\"title\":\"Legacy\"}', 1,
                    '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', NULL, 'users/alex'
                );",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let rec = store.get_by_path("projects/p1").unwrap();
        assert_eq!(rec.parent, "");
        assert_eq!(rec.path(), "projects/p1");
        assert_eq!(rec.data["title"], "Legacy");
        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn unified_fts_binary_chunked_embeddings_and_blob_text_indexing() {
        let store = Store::open_in_memory().unwrap();

        // 1. Legacy duplicate `record_fts` table must not exist.
        let legacy_fts: Option<String> = store
            .conn()
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'record_fts'",
                [],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        assert!(legacy_fts.is_none(), "record_fts must be unified into records_fts");

        // 2. Binary vector BLOB encoding + multi-chunk cross-collection semantic search.
        let v0 = vec![0.1f32, 0.99, 0.0];
        let v1 = vec![0.99f32, 0.05, 0.0];
        assert_eq!(decode_vector_blob(&encode_vector_blob(&v1)).unwrap(), v1);

        store
            .replace_record_embeddings(
                "memories/m1",
                "memories",
                "users/alex",
                "embed-v1",
                "hash_m1",
                &[v0, v1],
            )
            .unwrap();
        store
            .replace_record_embeddings(
                "decisions/d1",
                "decisions",
                "users/sam",
                "embed-v1",
                "hash_d1",
                &[vec![0.8f32, 0.2, 0.0]],
            )
            .unwrap();
        assert_eq!(
            store.record_embedding_hash("memories/m1", "embed-v1").unwrap().as_deref(),
            Some("hash_m1")
        );

        // Stored as binary BLOB (vector_json empty).
        let (blob_len, json_str): (i64, String) = store
            .conn()
            .query_row(
                "SELECT length(vector_blob), vector_json FROM record_embeddings WHERE path = 'memories/m1' AND chunk_index = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(blob_len, 12);
        assert!(json_str.is_empty());

        // Cross-collection search deduplicates chunks by max similarity and does not drop other owners.
        let hits = store
            .semantic_search_collections(
                &["memories".into(), "decisions".into()],
                "embed-v1",
                &[1.0, 0.0, 0.0],
                10,
            )
            .unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].0, "memories/m1");
        assert!(hits[0].1 > 0.99);
        assert_eq!(hits[1].0, "decisions/d1");

        // 3. `searchable: false` exclusion, redaction-safe embedding exclusion, and blob_derived text.
        let spec: schema::Collection = serde_json::from_value(json!({
            "name": "memories",
            "type_name": "memory",
            "fields": [
                {"name": "content", "kind": "string", "required": true},
                {"name": "noisy_blob_id", "kind": "string", "searchable": false},
                {"name": "secret_token", "kind": "string"},
                {"name": "attachment", "kind": "reference", "collection": "blobs"}
            ],
            "policy": {
                "fields": {
                    "secret_token": { "read": "in_group(actor, \"groups/admins\")" }
                }
            }
        }))
        .unwrap();
        store.register_collection(&spec, "superusers/alex").unwrap();

        let blob = store
            .put_blob(b"raw pdf bytes", "application/pdf", "household", "superusers/alex")
            .unwrap();
        store
            .put_blob_derived(&crate::BlobDerived {
                sha256: blob.sha256.clone(),
                extracted_text: Some("quarterly kubernetes migration postmortem".into()),
                ..Default::default()
            })
            .unwrap();

        let rec = store
            .create(
                "memories",
                Some("m-blob"),
                json!({
                    "content": "Architecture notes about WAL checkpoints",
                    "noisy_blob_id": "zxq_unsearchable_9911",
                    "secret_token": "top_secret_4488",
                    "attachment": blob.path,
                }),
                "superusers/alex",
            )
            .unwrap();

        let admin = crate::Principal::Superuser {
            id: "alex".into(),
            email: "alex@example.com".into(),
        };
        // Linked blob extracted_text is indexed in FTS5!
        let blob_hits = store.search(&admin, "kubernetes postmortem", None, 10).unwrap();
        assert_eq!(blob_hits.len(), 1);
        assert_eq!(blob_hits[0].path, rec.path());

        // `searchable: false` field is excluded from FTS5!
        let excluded_hits = store.search(&admin, "zxq_unsearchable_9911", None, 10).unwrap();
        assert!(excluded_hits.is_empty());

        // Embedding payload includes schema-generic `content` + linked blob text,
        // and excludes both `searchable: false` and `policy.fields.*.read`-guarded fields!
        let (_, chunks) = store.record_embedding_payload(&rec).unwrap();
        let joined = chunks.join("\n");
        assert!(joined.contains("WAL checkpoints"));
        assert!(joined.contains("kubernetes migration postmortem"));
        assert!(!joined.contains("zxq_unsearchable_9911"));
        assert!(!joined.contains("top_secret_4488"));

        // Collection purge removes associated embeddings too.
        store.delete_collection_force("memories", true).unwrap();
        let remaining_emb: i64 = store
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM record_embeddings WHERE collection = 'memories'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining_emb, 0);
    }

    #[test]
    fn custom_people_collection_full_lifecycle() {
        let store = Store::open_in_memory().unwrap();
        let spec: Collection = serde_json::from_value(json!({
            "name": "people",
            "type_name": "person",
            "fields": [
                {"name": "name", "kind": "string", "required": true}
            ]
        }))
        .unwrap();
        let created_coll = store.register_collection(&spec, "users/alex").unwrap();
        assert_eq!(created_coll.name, "people");

        let names: Vec<String> = store
            .collections()
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert!(names.contains(&"users".to_string()));
        assert!(names.contains(&"people".to_string()));

        let rec = store
            .create("people", Some("ada"), json!({"name": "Ada"}), "users/alex")
            .unwrap();
        assert_eq!(rec.path(), "people/ada");
        assert_eq!(store.get("people", "ada").unwrap().data["name"], "Ada");

        store.delete("people", "ada", None, "users/alex").unwrap();
        store.delete_collection("people").unwrap();
        assert!(matches!(store.collection("people"), Err(Error::NotFound(_))));
    }
}


//! Pluggable async database storage backends for Homestead.
//!
//! - [`SqliteBackend`] (default): runs embedded `rusqlite::Connection` on a dedicated single-writer
//!   worker thread with WAL mode, atomic `BEGIN IMMEDIATE` transactions, automatic rollback on
//!   drop, and zero external dependencies.
//! - `LibsqlBackend` (optional Cargo feature `turso`): connects to **Turso** (`libsql://...`) or
//!   self-hosted `sqld` (`http://...` / `https://...`) using the official `libsql` crate with
//!   `default-features = false, features = ["remote", "tls"]` (no duplicate C SQLite symbols).
//! - Designed around [`SqlDialect`], [`SqlValue`], [`SqlRow`], [`DbExecutor`], [`DbBackend`], and
//!   [`DbTransaction`] so additional backends (such as Postgres) can plug in behind the same async
//!   interface without re-architecting callers.

use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{mpsc, Arc};
use std::thread;

use rusqlite::{params_from_iter, Connection};
use tokio::sync::oneshot;

use crate::{Error, Result};

/// Boxed `Send` future returned by async [`DbExecutor`], [`DbBackend`], and [`DbTransaction`] methods.
pub type DbFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

/// SQL dialect spoken by a [`DbBackend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlDialect {
    Sqlite,
    Postgres,
}

impl SqlDialect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgres",
        }
    }
}

/// Backend-agnostic SQL parameter / column value.
#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl From<i64> for SqlValue {
    fn from(v: i64) -> Self {
        Self::Integer(v)
    }
}

impl From<i32> for SqlValue {
    fn from(v: i32) -> Self {
        Self::Integer(i64::from(v))
    }
}

impl From<u32> for SqlValue {
    fn from(v: u32) -> Self {
        Self::Integer(i64::from(v))
    }
}

impl From<u8> for SqlValue {
    fn from(v: u8) -> Self {
        Self::Integer(i64::from(v))
    }
}

impl From<usize> for SqlValue {
    fn from(v: usize) -> Self {
        Self::Integer(v.min(i64::MAX as usize) as i64)
    }
}

impl From<f64> for SqlValue {
    fn from(v: f64) -> Self {
        Self::Real(v)
    }
}

impl From<bool> for SqlValue {
    fn from(v: bool) -> Self {
        Self::Integer(if v { 1 } else { 0 })
    }
}

impl From<String> for SqlValue {
    fn from(v: String) -> Self {
        Self::Text(v)
    }
}

impl From<&String> for SqlValue {
    fn from(v: &String) -> Self {
        Self::Text(v.clone())
    }
}

impl From<&str> for SqlValue {
    fn from(v: &str) -> Self {
        Self::Text(v.to_string())
    }
}

impl From<Vec<u8>> for SqlValue {
    fn from(v: Vec<u8>) -> Self {
        Self::Blob(v)
    }
}

impl From<&[u8]> for SqlValue {
    fn from(v: &[u8]) -> Self {
        Self::Blob(v.to_vec())
    }
}

impl<T: Into<SqlValue>> From<Option<T>> for SqlValue {
    fn from(v: Option<T>) -> Self {
        match v {
            Some(inner) => inner.into(),
            None => Self::Null,
        }
    }
}

impl<T: Clone + Into<SqlValue>> From<&Option<T>> for SqlValue {
    fn from(v: &Option<T>) -> Self {
        match v {
            Some(inner) => inner.clone().into(),
            None => Self::Null,
        }
    }
}

impl From<rusqlite::types::Value> for SqlValue {
    fn from(v: rusqlite::types::Value) -> Self {
        match v {
            rusqlite::types::Value::Null => Self::Null,
            rusqlite::types::Value::Integer(i) => Self::Integer(i),
            rusqlite::types::Value::Real(f) => Self::Real(f),
            rusqlite::types::Value::Text(s) => Self::Text(s),
            rusqlite::types::Value::Blob(b) => Self::Blob(b),
        }
    }
}

impl From<&SqlValue> for rusqlite::types::Value {
    fn from(v: &SqlValue) -> Self {
        match v {
            SqlValue::Null => Self::Null,
            SqlValue::Integer(i) => Self::Integer(*i),
            SqlValue::Real(f) => Self::Real(*f),
            SqlValue::Text(s) => Self::Text(s.clone()),
            SqlValue::Blob(b) => Self::Blob(b.clone()),
        }
    }
}

/// Helper macro for building `&[SqlValue]` parameter slices ergonomically.
#[macro_export]
macro_rules! sql_params {
    () => {
        &[][..]
    };
    ($($param:expr),+ $(,)?) => {
        &[$($crate::db::SqlValue::from($param)),+][..]
    };
}

/// Typed conversion from a single [`SqlValue`] column.
pub trait FromSqlValue: Sized {
    fn from_sql_value(val: &SqlValue) -> Result<Self>;
}

impl FromSqlValue for SqlValue {
    fn from_sql_value(val: &SqlValue) -> Result<Self> {
        Ok(val.clone())
    }
}

impl FromSqlValue for i64 {
    fn from_sql_value(val: &SqlValue) -> Result<Self> {
        match val {
            SqlValue::Integer(i) => Ok(*i),
            other => Err(Error::Internal(format!(
                "expected SQL integer, got {other:?}"
            ))),
        }
    }
}

impl FromSqlValue for i32 {
    fn from_sql_value(val: &SqlValue) -> Result<Self> {
        let i = i64::from_sql_value(val)?;
        i32::try_from(i).map_err(|_| Error::Internal(format!("SQL integer {i} overflows i32")))
    }
}

impl FromSqlValue for u8 {
    fn from_sql_value(val: &SqlValue) -> Result<Self> {
        let i = i64::from_sql_value(val)?;
        u8::try_from(i).map_err(|_| Error::Internal(format!("SQL integer {i} overflows u8")))
    }
}

impl FromSqlValue for usize {
    fn from_sql_value(val: &SqlValue) -> Result<Self> {
        let i = i64::from_sql_value(val)?;
        usize::try_from(i).map_err(|_| Error::Internal(format!("SQL integer {i} overflows usize")))
    }
}

impl FromSqlValue for f64 {
    fn from_sql_value(val: &SqlValue) -> Result<Self> {
        match val {
            SqlValue::Real(f) => Ok(*f),
            SqlValue::Integer(i) => Ok(*i as f64),
            other => Err(Error::Internal(format!(
                "expected SQL real, got {other:?}"
            ))),
        }
    }
}

impl FromSqlValue for bool {
    fn from_sql_value(val: &SqlValue) -> Result<Self> {
        match val {
            SqlValue::Integer(i) => Ok(*i != 0),
            other => Err(Error::Internal(format!(
                "expected SQL bool/integer, got {other:?}"
            ))),
        }
    }
}

impl FromSqlValue for String {
    fn from_sql_value(val: &SqlValue) -> Result<Self> {
        match val {
            SqlValue::Text(s) => Ok(s.clone()),
            other => Err(Error::Internal(format!(
                "expected SQL text, got {other:?}"
            ))),
        }
    }
}

impl FromSqlValue for Vec<u8> {
    fn from_sql_value(val: &SqlValue) -> Result<Self> {
        match val {
            SqlValue::Blob(b) => Ok(b.clone()),
            other => Err(Error::Internal(format!(
                "expected SQL blob, got {other:?}"
            ))),
        }
    }
}

impl<T: FromSqlValue> FromSqlValue for Option<T> {
    fn from_sql_value(val: &SqlValue) -> Result<Self> {
        match val {
            SqlValue::Null => Ok(None),
            other => Ok(Some(T::from_sql_value(other)?)),
        }
    }
}

/// One materialized result row returned by [`DbExecutor::query`].
#[derive(Debug, Clone, PartialEq)]
pub struct SqlRow {
    values: Vec<SqlValue>,
}

impl SqlRow {
    pub fn new(values: Vec<SqlValue>) -> Self {
        Self { values }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn value(&self, idx: usize) -> Option<&SqlValue> {
        self.values.get(idx)
    }

    pub fn get<T: FromSqlValue>(&self, idx: usize) -> Result<T> {
        let val = self.values.get(idx).ok_or_else(|| {
            Error::Internal(format!(
                "SQL column index {idx} out of bounds (row has {} columns)",
                self.values.len()
            ))
        })?;
        T::from_sql_value(val)
    }
}

/// Shared async SQL execution interface implemented by both [`DbBackend`] and [`DbTransaction`].
pub trait DbExecutor: Send + Sync {
    fn dialect(&self) -> SqlDialect;

    /// Executes a parameterized statement and returns the number of affected rows.
    fn execute<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, u64>;

    /// Executes a batch of semicolon-separated SQL statements (used for DDL/migrations).
    fn execute_batch<'a>(&'a self, sql: &'a str) -> DbFuture<'a, ()>;

    /// Executes a parameterized query and returns all matching rows.
    fn query<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, Vec<SqlRow>>;

    /// Returns the last inserted rowid on this connection/transaction.
    fn last_insert_rowid<'a>(&'a self) -> DbFuture<'a, i64>;
}

/// Convenience helpers available on any [`DbExecutor`] (`DbBackend` or `DbTransaction`).
pub trait DbExecutorExt: DbExecutor {
    fn query_opt<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, Option<SqlRow>> {
        Box::pin(async move { Ok(self.query(sql, params).await?.into_iter().next()) })
    }

    fn query_one<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, SqlRow> {
        Box::pin(async move {
            self.query_opt(sql, params)
                .await?
                .ok_or_else(|| Error::NotFound("expected row not found".into()))
        })
    }

    fn query_scalar<'a, T: FromSqlValue + Send + 'static>(
        &'a self,
        sql: &'a str,
        params: &'a [SqlValue],
    ) -> DbFuture<'a, T> {
        Box::pin(async move {
            let row = self.query_one(sql, params).await?;
            row.get(0)
        })
    }

    fn query_scalar_opt<'a, T: FromSqlValue + Send + 'static>(
        &'a self,
        sql: &'a str,
        params: &'a [SqlValue],
    ) -> DbFuture<'a, Option<T>> {
        Box::pin(async move {
            match self.query_opt(sql, params).await? {
                Some(row) => Ok(Some(row.get(0)?)),
                None => Ok(None),
            }
        })
    }

    fn exists<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, bool> {
        Box::pin(async move { Ok(self.query_opt(sql, params).await?.is_some()) })
    }
}

impl<T: DbExecutor + ?Sized> DbExecutorExt for T {}

/// Interactive database transaction supporting multiple dependent queries/writes before commit.
///
/// Dropping a [`DbTransaction`] without calling [`commit`](DbTransaction::commit) automatically
/// rolls back the transaction.
pub trait DbTransaction: DbExecutor {
    fn commit(self: Box<Self>) -> DbFuture<'static, ()>;
    fn rollback(self: Box<Self>) -> DbFuture<'static, ()>;
}

/// Pluggable async database backend (Local SQLite, Turso/libSQL, or future Postgres).
pub trait DbBackend: DbExecutor + fmt::Debug {
    /// Short backend identifier (`"sqlite"`, `"libsql"`, `"postgres"`).
    fn kind(&self) -> &'static str;

    /// Safe human-readable summary for startup logs (never includes credentials/tokens).
    fn describe(&self) -> String;

    /// Returns `true` for remote networked databases (where local WAL pragmas and C-API
    /// SQLite file backups do not apply).
    fn is_remote(&self) -> bool {
        false
    }

    /// Starts an interactive ACID transaction.
    fn begin<'a>(&'a self) -> DbFuture<'a, Box<dyn DbTransaction>>;

    /// Returns the local SQLite database file path when backed by a local file.
    fn local_sqlite_path(&self) -> Option<&Path> {
        None
    }
}

// ── Database Configuration ──────────────────────────────────────────────────

/// Configuration for connecting to a remote Turso / libSQL (`sqld`) database.
#[derive(Clone)]
pub struct LibsqlConfig {
    pub url: String,
    pub auth_token: String,
}

impl fmt::Debug for LibsqlConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LibsqlConfig")
            .field("url", &self.url)
            .field(
                "auth_token",
                &if self.auth_token.is_empty() {
                    ""
                } else {
                    "[redacted]"
                },
            )
            .finish()
    }
}

/// Optional CLI flag overrides merged on top of `HOMESTEAD_DATABASE_*` environment variables.
#[derive(Clone, Debug, Default)]
pub struct DatabaseEnvOverrides {
    pub url: Option<String>,
}

/// Configuration for initializing a [`DbBackend`].
#[derive(Clone, Debug)]
pub enum DatabaseConfig {
    Sqlite { path: PathBuf },
    InMemory,
    Libsql(LibsqlConfig),
}

impl DatabaseConfig {
    /// Resolves database configuration from `HOMESTEAD_DATABASE_URL` / `HOMESTEAD_DATABASE_AUTH_TOKEN`
    /// (falling back to `default_sqlite_path` when no URL is specified).
    pub fn from_env_with_overrides(
        default_sqlite_path: PathBuf,
        overrides: DatabaseEnvOverrides,
    ) -> Result<Self> {
        let env_non_empty = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };

        let raw_url = overrides
            .url
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| env_non_empty("HOMESTEAD_DATABASE_URL"));

        let Some(url) = raw_url else {
            return Ok(Self::Sqlite {
                path: default_sqlite_path,
            });
        };

        if let Some(sqlite_path) = url
            .strip_prefix("sqlite://")
            .or_else(|| url.strip_prefix("file://"))
        {
            if sqlite_path == ":memory:" {
                return Ok(Self::InMemory);
            }
            if sqlite_path.is_empty() {
                return Err(Error::invalid("sqlite:// database URL must specify a path"));
            }
            return Ok(Self::Sqlite {
                path: PathBuf::from(sqlite_path),
            });
        }

        if url.starts_with("libsql://")
            || url.starts_with("https://")
            || url.starts_with("http://")
        {
            let parsed = url::Url::parse(&url)
                .map_err(|e| Error::invalid(format!("invalid database URL \"{url}\": {e}")))?;
            if parsed.host_str().is_none() {
                return Err(Error::invalid(format!(
                    "database URL \"{url}\" must include a host"
                )));
            }
            let auth_token = env_non_empty("HOMESTEAD_DATABASE_AUTH_TOKEN")
                .or_else(|| env_non_empty("TURSO_AUTH_TOKEN"))
                .unwrap_or_default();
            return Ok(Self::Libsql(LibsqlConfig { url, auth_token }));
        }

        if url.starts_with("postgres://") || url.starts_with("postgresql://") {
            return Err(Error::FailedPrecondition(
                "Postgres DbBackend is not yet implemented; use local SQLite or a Turso/libSQL URL (libsql://...)"
                    .into(),
            ));
        }

        Err(Error::invalid(format!(
            "unsupported database URL scheme in \"{url}\": expected sqlite://, libsql://, https://, or http://"
        )))
    }

    /// Instantiates the configured [`DbBackend`].
    pub async fn build(self) -> Result<Arc<dyn DbBackend>> {
        match self {
            Self::Sqlite { path } => Ok(Arc::new(SqliteBackend::open(&path)?)),
            Self::InMemory => Ok(Arc::new(SqliteBackend::open_in_memory()?)),
            Self::Libsql(cfg) => build_libsql_backend(cfg).await,
        }
    }
}

#[cfg(feature = "turso")]
async fn build_libsql_backend(cfg: LibsqlConfig) -> Result<Arc<dyn DbBackend>> {
    Ok(Arc::new(LibsqlBackend::connect(cfg).await?))
}

#[cfg(not(feature = "turso"))]
async fn build_libsql_backend(_cfg: LibsqlConfig) -> Result<Arc<dyn DbBackend>> {
    Err(Error::FailedPrecondition(
        "Turso / libSQL database backend requires building Homestead with `--features turso`"
            .into(),
    ))
}

// ── Local SQLite Backend (rusqlite on dedicated single-writer thread) ───────

enum SqliteCmd {
    Execute {
        sql: String,
        params: Vec<SqlValue>,
        reply: oneshot::Sender<Result<u64>>,
    },
    ExecuteBatch {
        sql: String,
        reply: oneshot::Sender<Result<()>>,
    },
    Query {
        sql: String,
        params: Vec<SqlValue>,
        reply: oneshot::Sender<Result<Vec<SqlRow>>>,
    },
    LastInsertRowId {
        reply: oneshot::Sender<Result<i64>>,
    },
    Begin {
        reply: oneshot::Sender<Result<mpsc::Sender<SqliteTxCmd>>>,
    },
}

enum SqliteTxCmd {
    Execute {
        sql: String,
        params: Vec<SqlValue>,
        reply: oneshot::Sender<Result<u64>>,
    },
    ExecuteBatch {
        sql: String,
        reply: oneshot::Sender<Result<()>>,
    },
    Query {
        sql: String,
        params: Vec<SqlValue>,
        reply: oneshot::Sender<Result<Vec<SqlRow>>>,
    },
    LastInsertRowId {
        reply: oneshot::Sender<Result<i64>>,
    },
    Commit {
        reply: oneshot::Sender<Result<()>>,
    },
    Rollback {
        reply: oneshot::Sender<Result<()>>,
    },
}

/// Embedded local SQLite [`DbBackend`] powered by `rusqlite` on a dedicated single-writer thread.
pub struct SqliteBackend {
    tx: mpsc::Sender<SqliteCmd>,
    path: Option<PathBuf>,
    label: String,
}

impl fmt::Debug for SqliteBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteBackend")
            .field("label", &self.label)
            .finish()
    }
}

impl SqliteBackend {
    /// Opens (or creates) a local SQLite database at `path` with WAL mode and foreign keys enabled.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path_buf = path.as_ref().to_path_buf();
        let conn = Connection::open(&path_buf)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
        let label = format!("sqlite ({})", path_buf.display());
        Ok(Self::from_connection(conn, Some(path_buf), label))
    }

    /// Opens an ephemeral in-memory SQLite database.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        Ok(Self::from_connection(conn, None, "sqlite (:memory:)".into()))
    }

    fn from_connection(conn: Connection, path: Option<PathBuf>, label: String) -> Self {
        let (tx, rx) = mpsc::channel::<SqliteCmd>();
        thread::Builder::new()
            .name("homestead-sqlite".into())
            .spawn(move || sqlite_worker_loop(conn, rx))
            .expect("spawn homestead-sqlite thread");
        Self { tx, path, label }
    }
}

fn sqlite_worker_loop(conn: Connection, rx: mpsc::Receiver<SqliteCmd>) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            SqliteCmd::Execute { sql, params, reply } => {
                let _ = reply.send(sqlite_execute(&conn, &sql, &params));
            }
            SqliteCmd::ExecuteBatch { sql, reply } => {
                let _ = reply.send(conn.execute_batch(&sql).map_err(Error::from));
            }
            SqliteCmd::Query { sql, params, reply } => {
                let _ = reply.send(sqlite_query(&conn, &sql, &params));
            }
            SqliteCmd::LastInsertRowId { reply } => {
                let _ = reply.send(Ok(conn.last_insert_rowid()));
            }
            SqliteCmd::Begin { reply } => {
                if let Err(e) = conn.execute_batch("BEGIN IMMEDIATE;") {
                    let _ = reply.send(Err(Error::from(e)));
                    continue;
                }
                let (tx_sender, tx_rx) = mpsc::channel::<SqliteTxCmd>();
                if reply.send(Ok(tx_sender)).is_err() {
                    let _ = conn.execute_batch("ROLLBACK;");
                    continue;
                }
                let mut finished = false;
                while let Ok(tcmd) = tx_rx.recv() {
                    match tcmd {
                        SqliteTxCmd::Execute { sql, params, reply } => {
                            let _ = reply.send(sqlite_execute(&conn, &sql, &params));
                        }
                        SqliteTxCmd::ExecuteBatch { sql, reply } => {
                            let _ = reply.send(conn.execute_batch(&sql).map_err(Error::from));
                        }
                        SqliteTxCmd::Query { sql, params, reply } => {
                            let _ = reply.send(sqlite_query(&conn, &sql, &params));
                        }
                        SqliteTxCmd::LastInsertRowId { reply } => {
                            let _ = reply.send(Ok(conn.last_insert_rowid()));
                        }
                        SqliteTxCmd::Commit { reply } => {
                            let res = conn.execute_batch("COMMIT;").map_err(Error::from);
                            finished = true;
                            let _ = reply.send(res);
                            break;
                        }
                        SqliteTxCmd::Rollback { reply } => {
                            let res = conn.execute_batch("ROLLBACK;").map_err(Error::from);
                            finished = true;
                            let _ = reply.send(res);
                            break;
                        }
                    }
                }
                if !finished {
                    let _ = conn.execute_batch("ROLLBACK;");
                }
            }
        }
    }
}

fn sqlite_execute(conn: &Connection, sql: &str, params: &[SqlValue]) -> Result<u64> {
    let vals: Vec<rusqlite::types::Value> = params.iter().map(Into::into).collect();
    let changed = conn.execute(sql, params_from_iter(vals))?;
    Ok(changed as u64)
}

fn sqlite_query(conn: &Connection, sql: &str, params: &[SqlValue]) -> Result<Vec<SqlRow>> {
    let vals: Vec<rusqlite::types::Value> = params.iter().map(Into::into).collect();
    let mut stmt = conn.prepare(sql)?;
    let col_count = stmt.column_count();
    let mut rows_out = Vec::new();
    let mut rows = stmt.query(params_from_iter(vals))?;
    while let Some(row) = rows.next()? {
        let mut row_vals = Vec::with_capacity(col_count);
        for i in 0..col_count {
            let v: rusqlite::types::Value = row.get(i)?;
            row_vals.push(SqlValue::from(v));
        }
        rows_out.push(SqlRow::new(row_vals));
    }
    Ok(rows_out)
}

fn worker_closed() -> Error {
    Error::Internal("sqlite worker thread exited unexpectedly".into())
}

impl DbExecutor for SqliteBackend {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Sqlite
    }

    fn execute<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, u64> {
        let (reply, rx) = oneshot::channel();
        let send_res = self.tx.send(SqliteCmd::Execute {
            sql: sql.to_string(),
            params: params.to_vec(),
            reply,
        });
        Box::pin(async move {
            send_res.map_err(|_| worker_closed())?;
            rx.await.map_err(|_| worker_closed())?
        })
    }

    fn execute_batch<'a>(&'a self, sql: &'a str) -> DbFuture<'a, ()> {
        let (reply, rx) = oneshot::channel();
        let send_res = self.tx.send(SqliteCmd::ExecuteBatch {
            sql: sql.to_string(),
            reply,
        });
        Box::pin(async move {
            send_res.map_err(|_| worker_closed())?;
            rx.await.map_err(|_| worker_closed())?
        })
    }

    fn query<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, Vec<SqlRow>> {
        let (reply, rx) = oneshot::channel();
        let send_res = self.tx.send(SqliteCmd::Query {
            sql: sql.to_string(),
            params: params.to_vec(),
            reply,
        });
        Box::pin(async move {
            send_res.map_err(|_| worker_closed())?;
            rx.await.map_err(|_| worker_closed())?
        })
    }

    fn last_insert_rowid<'a>(&'a self) -> DbFuture<'a, i64> {
        let (reply, rx) = oneshot::channel();
        let send_res = self.tx.send(SqliteCmd::LastInsertRowId { reply });
        Box::pin(async move {
            send_res.map_err(|_| worker_closed())?;
            rx.await.map_err(|_| worker_closed())?
        })
    }
}

impl DbBackend for SqliteBackend {
    fn kind(&self) -> &'static str {
        "sqlite"
    }

    fn describe(&self) -> String {
        self.label.clone()
    }

    fn begin<'a>(&'a self) -> DbFuture<'a, Box<dyn DbTransaction>> {
        let (reply, rx) = oneshot::channel();
        let send_res = self.tx.send(SqliteCmd::Begin { reply });
        Box::pin(async move {
            send_res.map_err(|_| worker_closed())?;
            let tx_sender = rx.await.map_err(|_| worker_closed())??;
            Ok(Box::new(SqliteTransaction { tx: tx_sender }) as Box<dyn DbTransaction>)
        })
    }

    fn local_sqlite_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

struct SqliteTransaction {
    tx: mpsc::Sender<SqliteTxCmd>,
}

impl DbExecutor for SqliteTransaction {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Sqlite
    }

    fn execute<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, u64> {
        let (reply, rx) = oneshot::channel();
        let send_res = self.tx.send(SqliteTxCmd::Execute {
            sql: sql.to_string(),
            params: params.to_vec(),
            reply,
        });
        Box::pin(async move {
            send_res.map_err(|_| worker_closed())?;
            rx.await.map_err(|_| worker_closed())?
        })
    }

    fn execute_batch<'a>(&'a self, sql: &'a str) -> DbFuture<'a, ()> {
        let (reply, rx) = oneshot::channel();
        let send_res = self.tx.send(SqliteTxCmd::ExecuteBatch {
            sql: sql.to_string(),
            reply,
        });
        Box::pin(async move {
            send_res.map_err(|_| worker_closed())?;
            rx.await.map_err(|_| worker_closed())?
        })
    }

    fn query<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, Vec<SqlRow>> {
        let (reply, rx) = oneshot::channel();
        let send_res = self.tx.send(SqliteTxCmd::Query {
            sql: sql.to_string(),
            params: params.to_vec(),
            reply,
        });
        Box::pin(async move {
            send_res.map_err(|_| worker_closed())?;
            rx.await.map_err(|_| worker_closed())?
        })
    }

    fn last_insert_rowid<'a>(&'a self) -> DbFuture<'a, i64> {
        let (reply, rx) = oneshot::channel();
        let send_res = self.tx.send(SqliteTxCmd::LastInsertRowId { reply });
        Box::pin(async move {
            send_res.map_err(|_| worker_closed())?;
            rx.await.map_err(|_| worker_closed())?
        })
    }
}

impl DbTransaction for SqliteTransaction {
    fn commit(self: Box<Self>) -> DbFuture<'static, ()> {
        let (reply, rx) = oneshot::channel();
        let send_res = self.tx.send(SqliteTxCmd::Commit { reply });
        Box::pin(async move {
            send_res.map_err(|_| worker_closed())?;
            rx.await.map_err(|_| worker_closed())?
        })
    }

    fn rollback(self: Box<Self>) -> DbFuture<'static, ()> {
        let (reply, rx) = oneshot::channel();
        let send_res = self.tx.send(SqliteTxCmd::Rollback { reply });
        Box::pin(async move {
            send_res.map_err(|_| worker_closed())?;
            rx.await.map_err(|_| worker_closed())?
        })
    }
}

// ── Optional Turso / libSQL Backend (--features turso) ──────────────────────

#[cfg(feature = "turso")]
pub struct LibsqlBackend {
    db: libsql::Database,
    conn: libsql::Connection,
    label: String,
}

#[cfg(feature = "turso")]
impl fmt::Debug for LibsqlBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LibsqlBackend")
            .field("label", &self.label)
            .finish()
    }
}

#[cfg(feature = "turso")]
fn to_libsql_value(v: &SqlValue) -> libsql::Value {
    match v {
        SqlValue::Null => libsql::Value::Null,
        SqlValue::Integer(i) => libsql::Value::Integer(*i),
        SqlValue::Real(f) => libsql::Value::Real(*f),
        SqlValue::Text(s) => libsql::Value::Text(s.clone()),
        SqlValue::Blob(b) => libsql::Value::Blob(b.clone()),
    }
}

#[cfg(feature = "turso")]
fn from_libsql_value(v: libsql::Value) -> SqlValue {
    match v {
        libsql::Value::Null => SqlValue::Null,
        libsql::Value::Integer(i) => SqlValue::Integer(i),
        libsql::Value::Real(f) => SqlValue::Real(f),
        libsql::Value::Text(s) => SqlValue::Text(s),
        libsql::Value::Blob(b) => SqlValue::Blob(b),
    }
}

#[cfg(feature = "turso")]
fn map_libsql_err(e: libsql::Error) -> Error {
    Error::Internal(format!("libsql: {e}"))
}

#[cfg(feature = "turso")]
async fn collect_libsql_rows(mut rows: libsql::Rows) -> Result<Vec<SqlRow>> {
    let col_count = rows.column_count().max(0) as usize;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.map_err(map_libsql_err)? {
        let mut vals = Vec::with_capacity(col_count);
        for i in 0..col_count {
            let v = row.get_value(i as i32).map_err(map_libsql_err)?;
            vals.push(from_libsql_value(v));
        }
        out.push(SqlRow::new(vals));
    }
    Ok(out)
}

#[cfg(feature = "turso")]
impl LibsqlBackend {
    /// Connects to a remote Turso (`libsql://...`) or self-hosted `sqld` (`http(s)://...`) server.
    pub async fn connect(cfg: LibsqlConfig) -> Result<Self> {
        let parsed = url::Url::parse(&cfg.url)
            .map_err(|e| Error::invalid(format!("invalid libsql URL: {e}")))?;
        let safe_host = parsed.host_str().unwrap_or("unknown");
        let label = format!("libsql ({}://{safe_host})", parsed.scheme());
        let db = libsql::Builder::new_remote(cfg.url, cfg.auth_token)
            .build()
            .await
            .map_err(map_libsql_err)?;
        let conn = db.connect().map_err(map_libsql_err)?;
        Ok(Self { db, conn, label })
    }
}

#[cfg(feature = "turso")]
impl DbExecutor for LibsqlBackend {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Sqlite
    }

    fn execute<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, u64> {
        let vals: Vec<libsql::Value> = params.iter().map(to_libsql_value).collect();
        Box::pin(async move {
            self.conn
                .execute(sql, libsql::params_from_iter(vals))
                .await
                .map_err(map_libsql_err)
        })
    }

    fn execute_batch<'a>(&'a self, sql: &'a str) -> DbFuture<'a, ()> {
        Box::pin(async move {
            self.conn
                .execute_batch(sql)
                .await
                .map_err(map_libsql_err)?;
            Ok(())
        })
    }

    fn query<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, Vec<SqlRow>> {
        let vals: Vec<libsql::Value> = params.iter().map(to_libsql_value).collect();
        Box::pin(async move {
            let rows = self
                .conn
                .query(sql, libsql::params_from_iter(vals))
                .await
                .map_err(map_libsql_err)?;
            collect_libsql_rows(rows).await
        })
    }

    fn last_insert_rowid<'a>(&'a self) -> DbFuture<'a, i64> {
        Box::pin(async move {
            let row = self.query_one("SELECT last_insert_rowid()", &[]).await?;
            row.get(0)
        })
    }
}

#[cfg(feature = "turso")]
impl DbBackend for LibsqlBackend {
    fn kind(&self) -> &'static str {
        "libsql"
    }

    fn describe(&self) -> String {
        self.label.clone()
    }

    fn is_remote(&self) -> bool {
        true
    }

    fn begin<'a>(&'a self) -> DbFuture<'a, Box<dyn DbTransaction>> {
        Box::pin(async move {
            let tx_conn = self.db.connect().map_err(map_libsql_err)?;
            let tx = tx_conn
                .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
                .await
                .map_err(map_libsql_err)?;
            Ok(Box::new(LibsqlTransaction {
                tx: tokio::sync::Mutex::new(Some(tx)),
            }) as Box<dyn DbTransaction>)
        })
    }
}

#[cfg(feature = "turso")]
struct LibsqlTransaction {
    tx: tokio::sync::Mutex<Option<libsql::Transaction>>,
}

#[cfg(feature = "turso")]
impl DbExecutor for LibsqlTransaction {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Sqlite
    }

    fn execute<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, u64> {
        let vals: Vec<libsql::Value> = params.iter().map(to_libsql_value).collect();
        Box::pin(async move {
            let guard = self.tx.lock().await;
            let tx = guard
                .as_ref()
                .ok_or_else(|| Error::Internal("transaction already finished".into()))?;
            tx.execute(sql, libsql::params_from_iter(vals))
                .await
                .map_err(map_libsql_err)
        })
    }

    fn execute_batch<'a>(&'a self, sql: &'a str) -> DbFuture<'a, ()> {
        Box::pin(async move {
            let guard = self.tx.lock().await;
            let tx = guard
                .as_ref()
                .ok_or_else(|| Error::Internal("transaction already finished".into()))?;
            tx.execute_batch(sql).await.map_err(map_libsql_err)?;
            Ok(())
        })
    }

    fn query<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, Vec<SqlRow>> {
        let vals: Vec<libsql::Value> = params.iter().map(to_libsql_value).collect();
        Box::pin(async move {
            let guard = self.tx.lock().await;
            let tx = guard
                .as_ref()
                .ok_or_else(|| Error::Internal("transaction already finished".into()))?;
            let rows = tx
                .query(sql, libsql::params_from_iter(vals))
                .await
                .map_err(map_libsql_err)?;
            collect_libsql_rows(rows).await
        })
    }

    fn last_insert_rowid<'a>(&'a self) -> DbFuture<'a, i64> {
        Box::pin(async move {
            let row = self.query_one("SELECT last_insert_rowid()", &[]).await?;
            row.get(0)
        })
    }
}

#[cfg(feature = "turso")]
impl DbTransaction for LibsqlTransaction {
    fn commit(self: Box<Self>) -> DbFuture<'static, ()> {
        Box::pin(async move {
            let mut guard = self.tx.lock().await;
            let tx = guard
                .take()
                .ok_or_else(|| Error::Internal("transaction already finished".into()))?;
            tx.commit().await.map_err(map_libsql_err)
        })
    }

    fn rollback(self: Box<Self>) -> DbFuture<'static, ()> {
        Box::pin(async move {
            let mut guard = self.tx.lock().await;
            let tx = guard
                .take()
                .ok_or_else(|| Error::Internal("transaction already finished".into()))?;
            tx.rollback().await.map_err(map_libsql_err)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the full backend contract suite against any [`DbBackend`] implementation.
    async fn run_backend_contract(db: &dyn DbBackend) {
        assert_eq!(db.dialect(), SqlDialect::Sqlite);

        db.execute_batch(
            "CREATE TABLE items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                score REAL,
                flag INTEGER NOT NULL DEFAULT 0,
                raw BLOB
             );
             CREATE VIRTUAL TABLE items_fts USING fts5(name);",
        )
        .await
        .unwrap();

        // pragma_table_info check (used by Homestead migrations)
        let has_score = db
            .exists(
                "SELECT 1 FROM pragma_table_info('items') WHERE name = ?1",
                sql_params!["score"],
            )
            .await
            .unwrap();
        assert!(has_score);

        // Insert + typed query + FTS5
        let n = db
            .execute(
                "INSERT INTO items (name, score, flag, raw) VALUES (?1, ?2, ?3, ?4)",
                sql_params!["Grace Parish", 9.5f64, true, vec![1u8, 2, 3]],
            )
            .await
            .unwrap();
        assert_eq!(n, 1);
        let id1 = db.last_insert_rowid().await.unwrap();
        assert_eq!(id1, 1);

        db.execute(
            "INSERT INTO items_fts (name) VALUES (?1)",
            sql_params!["Grace Parish"],
        )
        .await
        .unwrap();
        let fts_hits: i64 = db
            .query_scalar(
                "SELECT COUNT(*) FROM items_fts WHERE items_fts MATCH ?1",
                sql_params!["Grace"],
            )
            .await
            .unwrap();
        assert_eq!(fts_hits, 1);

        let row = db
            .query_one(
                "SELECT id, name, score, flag, raw FROM items WHERE id = ?1",
                sql_params![id1],
            )
            .await
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 1);
        assert_eq!(row.get::<String>(1).unwrap(), "Grace Parish");
        assert_eq!(row.get::<Option<f64>>(2).unwrap(), Some(9.5));
        assert!(row.get::<bool>(3).unwrap());
        assert_eq!(row.get::<Vec<u8>>(4).unwrap(), vec![1u8, 2, 3]);

        // Interactive transaction: commit persists writes
        let tx = db.begin().await.unwrap();
        tx.execute(
            "INSERT INTO items (name, score, flag) VALUES (?1, ?2, ?3)",
            sql_params!["Committed", None::<f64>, false],
        )
        .await
        .unwrap();
        let tx_id = tx.last_insert_rowid().await.unwrap();
        assert_eq!(tx_id, 2);
        let count_in_tx: i64 = tx
            .query_scalar("SELECT COUNT(*) FROM items", &[])
            .await
            .unwrap();
        assert_eq!(count_in_tx, 2);
        tx.commit().await.unwrap();

        let count_after_commit: i64 = db
            .query_scalar("SELECT COUNT(*) FROM items", &[])
            .await
            .unwrap();
        assert_eq!(count_after_commit, 2);

        // Explicit rollback reverts writes
        let tx_rb = db.begin().await.unwrap();
        tx_rb
            .execute(
                "INSERT INTO items (name, flag) VALUES (?1, ?2)",
                sql_params!["RolledBack", false],
            )
            .await
            .unwrap();
        tx_rb.rollback().await.unwrap();

        // Implicit rollback on drop reverts writes
        {
            let tx_drop = db.begin().await.unwrap();
            tx_drop
                .execute(
                    "INSERT INTO items (name, flag) VALUES (?1, ?2)",
                    sql_params!["Dropped", false],
                )
                .await
                .unwrap();
        }

        let final_count: i64 = db
            .query_scalar("SELECT COUNT(*) FROM items", &[])
            .await
            .unwrap();
        assert_eq!(final_count, 2);
    }

    #[tokio::test]
    async fn sqlite_backend_passes_full_db_contract() {
        let db = SqliteBackend::open_in_memory().unwrap();
        assert_eq!(db.kind(), "sqlite");
        assert!(!db.is_remote());
        assert!(db.local_sqlite_path().is_none());
        run_backend_contract(&db).await;

        // Verify file-backed SQLite persists across reopen.
        let path = std::env::temp_dir().join(format!("hs-db-test-{}.db", crate::ids::random(8)));
        {
            let file_db = SqliteBackend::open(&path).unwrap();
            assert_eq!(file_db.local_sqlite_path(), Some(path.as_path()));
            file_db
                .execute_batch("CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);")
                .await
                .unwrap();
            file_db
                .execute(
                    "INSERT INTO kv (k, v) VALUES (?1, ?2)",
                    sql_params!["church", "grace"],
                )
                .await
                .unwrap();
        }
        let reopened = SqliteBackend::open(&path).unwrap();
        let v: String = reopened
            .query_scalar("SELECT v FROM kv WHERE k = ?1", sql_params!["church"])
            .await
            .unwrap();
        assert_eq!(v, "grace");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[cfg(not(feature = "turso"))]
    #[tokio::test]
    async fn libsql_config_explains_feature_flag_when_turso_disabled() {
        let cfg = DatabaseConfig::Libsql(LibsqlConfig {
            url: "libsql://grace-org.turso.io".into(),
            auth_token: "tok".into(),
        });
        let err = cfg.build().await.unwrap_err();
        assert!(
            err.to_string().contains("--features turso"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn database_config_parses_urls_and_redacts_auth_token() {
        let cfg = LibsqlConfig {
            url: "libsql://grace-org.turso.io".into(),
            auth_token: "eyJhbGciOiJFZERTQSJ9.super-secret".into(),
        };
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("super-secret"));
        assert!(dbg.contains("[redacted]"));

        let local = DatabaseConfig::from_env_with_overrides(
            PathBuf::from("/tmp/default.db"),
            DatabaseEnvOverrides {
                url: Some("sqlite:///tmp/custom.db".into()),
            },
        )
        .unwrap();
        assert!(matches!(local, DatabaseConfig::Sqlite { path } if path == Path::new("/tmp/custom.db")));

        let mem = DatabaseConfig::from_env_with_overrides(
            PathBuf::from("/tmp/default.db"),
            DatabaseEnvOverrides {
                url: Some("sqlite://:memory:".into()),
            },
        )
        .unwrap();
        assert!(matches!(mem, DatabaseConfig::InMemory));

        let turso = DatabaseConfig::from_env_with_overrides(
            PathBuf::from("/tmp/default.db"),
            DatabaseEnvOverrides {
                url: Some("libsql://grace-org.turso.io".into()),
            },
        )
        .unwrap();
        assert!(matches!(turso, DatabaseConfig::Libsql(_)));

        let pg = DatabaseConfig::from_env_with_overrides(
            PathBuf::from("/tmp/default.db"),
            DatabaseEnvOverrides {
                url: Some("postgres://user:pass@host/db".into()),
            },
        );
        assert!(pg.is_err());

        let bad = DatabaseConfig::from_env_with_overrides(
            PathBuf::from("/tmp/default.db"),
            DatabaseEnvOverrides {
                url: Some("mysql://host/db".into()),
            },
        );
        assert!(bad.is_err());
    }
}

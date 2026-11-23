//! App schema manifests and collection binding storage.
//!
//! Apps declare their own collection names (`recipes`, `chores`, ...).
//! Household-owned collections live in `collections`, and
//! `app_collection_bindings` maps `(app_id, app_collection, schema_version)`
//! onto a household `target_collection` with optional CEL scoping `filter`,
//! create `defaults`, and `field_map`.

use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::schema::{self, Collection};
use crate::{app, filter, ids, store, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS app_collection_bindings (
    id                 TEXT PRIMARY KEY,
    app_id             TEXT NOT NULL,
    app_collection     TEXT NOT NULL,
    schema_version     INTEGER NOT NULL DEFAULT 1,
    target_collection  TEXT NOT NULL,
    filter             TEXT,
    defaults           TEXT NOT NULL DEFAULT '{}',
    field_map          TEXT NOT NULL DEFAULT '{}',
    create_time        TEXT NOT NULL,
    update_time        TEXT NOT NULL,
    UNIQUE (app_id, app_collection, schema_version)
);
CREATE INDEX IF NOT EXISTS app_collection_bindings_by_target
    ON app_collection_bindings (target_collection);
CREATE TABLE IF NOT EXISTS app_schemas (
    app_id          TEXT NOT NULL,
    schema_version  INTEGER NOT NULL,
    collections     TEXT NOT NULL,
    create_time     TEXT NOT NULL,
    PRIMARY KEY (app_id, schema_version)
);
"#;

fn default_schema_version() -> u32 {
    1
}

/// Maps an app-local collection name to a household-owned collection.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Binding {
    pub id: String,
    pub path: String,
    pub app_id: String,
    pub app_collection: String,
    pub schema_version: u32,
    pub target_collection: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(default)]
    pub defaults: Map<String, Value>,
    #[serde(default)]
    pub field_map: BTreeMap<String, String>,
    pub create_time: String,
    pub update_time: String,
}

/// Input for creating or updating an app collection binding.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NewBinding {
    pub app_id: String,
    pub app_collection: String,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub target_collection: String,
    #[serde(default)]
    pub filter: Option<String>,
    #[serde(default)]
    pub defaults: Map<String, Value>,
    #[serde(default)]
    pub field_map: BTreeMap<String, String>,
}

/// One persisted version of an app's declared schema.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppSchemaRecord {
    pub app_id: String,
    pub schema_version: u32,
    pub collections: Vec<Collection>,
    pub create_time: String,
}

/// How an admin chooses to provision a collection declared by an app.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum CollectionResolution {
    /// Creates `<name>` if free, or a sanitized `<app_ns>_<name>` if taken,
    /// and binds `(app_id, name)` to it.
    #[default]
    CreateDefault,
    /// Binds `(app_id, name)` onto an existing household collection.
    BindExisting {
        target_collection: String,
        #[serde(default)]
        filter: Option<String>,
        #[serde(default)]
        defaults: Map<String, Value>,
        #[serde(default)]
        field_map: BTreeMap<String, String>,
    },
    /// Creates a distinct household collection named `target_name` (or an
    /// auto-derived `<app_ns>_<name>` if omitted/empty) and binds `(app_id, name)` to it.
    CreateSeparate {
        #[serde(default)]
        target_name: String,
    },
}

struct FilterValidator;

impl filter::FieldMap for FilterValidator {
    fn column(&self, path: &str) -> Result<String> {
        filter::check_path(path)?;
        Ok(path.to_string())
    }
}

/// Validates a CEL filter string without binding it to SQL columns.
pub fn validate_filter(expr: &str) -> Result<()> {
    filter::compile(expr, &FilterValidator)?;
    Ok(())
}

/// Checks whether `target` is a valid `ext.<namespace>.<key>` path using
/// snake_case identifier segments (matching `filter::check_path`).
pub fn is_valid_ext_target(target: &str) -> bool {
    let Some(rest) = target.strip_prefix("ext.") else {
        return false;
    };
    let mut parts = rest.split('.');
    let Some(ns) = parts.next() else {
        return false;
    };
    let mut has_key = false;
    if !schema::is_identifier(ns) {
        return false;
    }
    for seg in parts {
        has_key = true;
        if !schema::is_identifier(seg) {
            return false;
        }
    }
    has_key
}

fn validate_field_map(field_map: &BTreeMap<String, String>, target: &Collection) -> Result<()> {
    for (app_field, target_path) in field_map {
        if !schema::is_identifier(app_field)
            || schema::RESERVED_FIELD_NAMES.contains(&app_field.as_str())
        {
            return Err(Error::invalid(format!(
                "field_map key \"{app_field}\" is not a valid field name"
            )));
        }
        let is_top_level = target.fields.iter().any(|f| f.name == *target_path);
        if !is_top_level && !is_valid_ext_target(target_path) {
            return Err(Error::invalid(format!(
                "field_map target \"{target_path}\" must be a field on \"{}\" or ext.<namespace>.<key>",
                target.name
            )));
        }
    }
    Ok(())
}

/// Sanitizes an app ID into a valid `ext.<namespace>` and collection prefix
/// identifier (`[a-z][a-z0-9_]*`, matching `filter::check_path` and Task 02's
/// `sanitized_prefixed_name`).
pub fn sanitize_namespace(app_id: &str) -> String {
    let mut app_ns: String = app::default_namespace(app_id)
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if !app_ns
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_lowercase)
    {
        app_ns.insert(0, 'a');
    }
    app_ns
}

/// Produces a valid, collision-free collection name (`[a-z][a-z0-9_]*`, max 48
/// chars, not reserved, not in `taken`) by prefixing `coll_name` with a
/// sanitized version of `app_id`.
pub(crate) fn sanitized_prefixed_name(
    app_id: &str,
    coll_name: &str,
    taken: &HashSet<String>,
) -> String {
    let app_ns = sanitize_namespace(app_id);

    let base = build_prefixed_base(&app_ns, coll_name, schema::MAX_IDENT_LEN);
    if !taken.contains(&base) && schema::validate_collection_name(&base).is_ok() {
        return base;
    }

    for n in 2u32.. {
        let suffix = format!("_{n}");
        let max_base = schema::MAX_IDENT_LEN.saturating_sub(suffix.len());
        let mut prefix = base.chars().take(max_base).collect::<String>();
        while prefix.len() > 1 && prefix.ends_with('_') {
            prefix.pop();
        }
        let cand = format!("{prefix}{suffix}");
        if !taken.contains(&cand) && schema::validate_collection_name(&cand).is_ok() {
            return cand;
        }
    }
    unreachable!("unbounded suffix loop always finds a free name")
}

fn build_prefixed_base(app_ns: &str, coll_name: &str, max_len: usize) -> String {
    let full = format!("{app_ns}_{coll_name}");
    if full.len() <= max_len {
        return full;
    }
    if coll_name.len() + 2 <= max_len {
        let prefix_budget = max_len - 1 - coll_name.len();
        let mut prefix: String = app_ns.chars().take(prefix_budget).collect();
        while prefix.len() > 1 && prefix.ends_with('_') {
            prefix.pop();
        }
        return format!("{prefix}_{coll_name}");
    }
    let prefix_len = app_ns.len().min(8);
    let mut prefix: String = app_ns.chars().take(prefix_len).collect();
    while prefix.len() > 1 && prefix.ends_with('_') {
        prefix.pop();
    }
    let coll_budget = max_len.saturating_sub(prefix.len() + 1);
    let coll_part: String = coll_name.chars().take(coll_budget).collect();
    format!("{prefix}_{coll_part}")
}

fn rewrite_kind_refs(kind: &mut schema::Kind, mapping: &HashMap<String, String>) {
    match kind {
        schema::Kind::Reference { collection } => {
            if let Some(target) = mapping.get(collection.as_str()) {
                *collection = target.clone();
            }
        }
        schema::Kind::Array { of } => rewrite_kind_refs(of, mapping),
        schema::Kind::Object { fields } => {
            for f in fields {
                rewrite_kind_refs(&mut f.kind, mapping);
            }
        }
        schema::Kind::String
        | schema::Kind::Enum { .. }
        | schema::Kind::Number
        | schema::Kind::Bool
        | schema::Kind::Timestamp
        | schema::Kind::Money => {}
    }
}

fn row_to_binding(r: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Binding>> {
    let id: String = r.get(0)?;
    let app_id: String = r.get(1)?;
    let app_collection: String = r.get(2)?;
    let schema_version: u32 = r.get(3)?;
    let target_collection: String = r.get(4)?;
    let filter: Option<String> = r.get(5)?;
    let defaults_raw: String = r.get(6)?;
    let field_map_raw: String = r.get(7)?;
    let create_time: String = r.get(8)?;
    let update_time: String = r.get(9)?;
    let defaults: Map<String, Value> = match serde_json::from_str(&defaults_raw) {
        Ok(v) => v,
        Err(e) => {
            return Ok(Err(Error::Internal(format!(
                "stored binding defaults are invalid JSON: {e}"
            ))))
        }
    };
    let field_map: BTreeMap<String, String> = match serde_json::from_str(&field_map_raw) {
        Ok(v) => v,
        Err(e) => {
            return Ok(Err(Error::Internal(format!(
                "stored binding field_map is invalid JSON: {e}"
            ))))
        }
    };
    Ok(Ok(Binding {
        path: format!("bindings/{id}"),
        id,
        app_id,
        app_collection,
        schema_version,
        target_collection,
        filter,
        defaults,
        field_map,
        create_time,
        update_time,
    }))
}

pub(crate) fn save_app_schema_conn(
    conn: &Connection,
    app_id: &str,
    schema_version: u32,
    collections: &[Collection],
) -> Result<()> {
    ids::validate(app_id)?;
    if schema_version < 1 {
        return Err(Error::invalid("schema_version must be at least 1"));
    }
    let mut seen = HashSet::with_capacity(collections.len());
    for coll in collections {
        schema::validate_collection_spec(coll)?;
        if !seen.insert(coll.name.as_str()) {
            return Err(Error::invalid(format!(
                "collection \"{}\" is declared more than once",
                coll.name
            )));
        }
    }
    let json = serde_json::to_string(collections)
        .map_err(|e| Error::Internal(format!("can't serialize app schema: {e}")))?;
    let now = timefmt::now();
    conn.execute(
        "INSERT INTO app_schemas (app_id, schema_version, collections, create_time)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (app_id, schema_version) DO UPDATE SET
           collections = excluded.collections,
           create_time = excluded.create_time",
        params![app_id, schema_version, json, now],
    )?;
    Ok(())
}

pub(crate) fn resolve_binding_conn(
    conn: &Connection,
    app_id: &str,
    app_collection: &str,
    schema_version: Option<u32>,
) -> Result<Option<Binding>> {
    let row = match schema_version {
        Some(ver) => conn
            .query_row(
                "SELECT id, app_id, app_collection, schema_version, target_collection,
                        filter, defaults, field_map, create_time, update_time
                 FROM app_collection_bindings
                 WHERE app_id = ?1 AND app_collection = ?2 AND schema_version = ?3",
                params![app_id, app_collection, ver],
                row_to_binding,
            )
            .optional()?,
        None => conn
            .query_row(
                "SELECT id, app_id, app_collection, schema_version, target_collection,
                        filter, defaults, field_map, create_time, update_time
                 FROM app_collection_bindings
                 WHERE app_id = ?1 AND app_collection = ?2
                 ORDER BY schema_version DESC LIMIT 1",
                params![app_id, app_collection],
                row_to_binding,
            )
            .optional()?,
    };
    row.transpose()
}

pub(crate) fn upsert_binding_conn(conn: &Connection, b: NewBinding) -> Result<Binding> {
    ids::validate(&b.app_id)?;
    if !schema::is_valid_collection_ref(&b.app_collection) {
        return Err(Error::invalid(format!(
            "app_collection \"{}\" is not a valid collection name",
            b.app_collection
        )));
    }
    if b.schema_version < 1 {
        return Err(Error::invalid("schema_version must be at least 1"));
    }
    let target = if b.target_collection == "people" {
        schema::people_collection()
    } else {
        store::get_collection_conn(conn, &b.target_collection)?
    };
    let filter_clean = b.filter.and_then(|f| {
        let trimmed = f.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    });
    if let Some(ref expr) = filter_clean {
        validate_filter(expr)?;
    }
    validate_field_map(&b.field_map, &target)?;

    let defaults_json = serde_json::to_string(&b.defaults)
        .map_err(|e| Error::Internal(format!("can't serialize defaults: {e}")))?;
    let field_map_json = serde_json::to_string(&b.field_map)
        .map_err(|e| Error::Internal(format!("can't serialize field_map: {e}")))?;
    let now = timefmt::now();

    let existing: Option<(String, String)> = conn
        .query_row(
            "SELECT id, create_time FROM app_collection_bindings
             WHERE app_id = ?1 AND app_collection = ?2 AND schema_version = ?3",
            params![b.app_id, b.app_collection, b.schema_version],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;

    let (id, create_time) = match existing {
        Some((id, create_time)) => {
            conn.execute(
                "UPDATE app_collection_bindings
                 SET target_collection = ?2, filter = ?3, defaults = ?4, field_map = ?5, update_time = ?6
                 WHERE id = ?1",
                params![
                    id,
                    b.target_collection,
                    filter_clean,
                    defaults_json,
                    field_map_json,
                    now
                ],
            )?;
            (id, create_time)
        }
        None => {
            let id = ids::generate("bd");
            conn.execute(
                "INSERT INTO app_collection_bindings
                 (id, app_id, app_collection, schema_version, target_collection,
                  filter, defaults, field_map, create_time, update_time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    id,
                    b.app_id,
                    b.app_collection,
                    b.schema_version,
                    b.target_collection,
                    filter_clean,
                    defaults_json,
                    field_map_json,
                    now,
                    now
                ],
            )?;
            (id, now.clone())
        }
    };

    Ok(Binding {
        path: format!("bindings/{id}"),
        id,
        app_id: b.app_id,
        app_collection: b.app_collection,
        schema_version: b.schema_version,
        target_collection: b.target_collection,
        filter: filter_clean,
        defaults: b.defaults,
        field_map: b.field_map,
        create_time,
        update_time: now,
    })
}

fn existing_collection_names_conn(conn: &Connection) -> Result<HashSet<String>> {
    let mut names = HashSet::new();
    names.insert("people".to_string());
    let mut stmt = conn.prepare("SELECT name FROM collections")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    for row in rows {
        names.insert(row?);
    }
    Ok(names)
}

enum PlannedAction {
    Create {
        spec: Collection,
        target_name: String,
    },
    Bind {
        target_collection: String,
        filter: Option<String>,
        defaults: Map<String, Value>,
        field_map: BTreeMap<String, String>,
    },
}

pub(crate) fn provision_app_collections_conn(
    conn: &Connection,
    app_id: &str,
    schema_version: u32,
    collections: &[Collection],
    resolutions: &HashMap<String, CollectionResolution>,
    actor: &str,
) -> Result<Vec<Binding>> {
    ids::validate(app_id)?;
    if schema_version < 1 {
        return Err(Error::invalid("schema_version must be at least 1"));
    }

    let mut normalized = Vec::with_capacity(collections.len());
    let mut declared_names = HashSet::with_capacity(collections.len());
    for coll in collections {
        let spec = schema::normalize_collection_spec(coll)?;
        if !declared_names.insert(spec.name.clone()) {
            return Err(Error::invalid(format!(
                "collection \"{}\" is declared more than once",
                spec.name
            )));
        }
        normalized.push(spec);
    }
    for key in resolutions.keys() {
        if !declared_names.contains(key) {
            return Err(Error::invalid(format!(
                "collection_resolutions mentions unknown collection \"{key}\""
            )));
        }
    }
    if normalized.is_empty() {
        return Ok(Vec::new());
    }

    let existing_names = existing_collection_names_conn(conn)?;
    let mut taken_names = existing_names.clone();
    let mut actions: Vec<Option<PlannedAction>> = (0..normalized.len()).map(|_| None).collect();

    // Pass 1: plan explicit BindExisting and CreateSeparate resolutions so
    // explicit target names reserve their slots before CreateDefault runs.
    for (idx, spec) in normalized.iter().enumerate() {
        match resolutions.get(&spec.name) {
            Some(CollectionResolution::CreateSeparate { target_name }) => {
                let chosen = if target_name.is_empty() {
                    let name = sanitized_prefixed_name(app_id, &spec.name, &taken_names);
                    taken_names.insert(name.clone());
                    name
                } else {
                    schema::validate_collection_name(target_name)?;
                    if !taken_names.insert(target_name.clone()) {
                        return Err(Error::AlreadyExists(format!(
                            "collection \"{target_name}\" already exists"
                        )));
                    }
                    target_name.clone()
                };
                actions[idx] = Some(PlannedAction::Create {
                    spec: spec.clone(),
                    target_name: chosen,
                });
            }
            Some(CollectionResolution::BindExisting {
                target_collection,
                filter,
                defaults,
                field_map,
            }) => {
                if !existing_names.contains(target_collection) {
                    return Err(Error::NotFound(format!(
                        "no collection named \"{target_collection}\""
                    )));
                }
                actions[idx] = Some(PlannedAction::Bind {
                    target_collection: target_collection.clone(),
                    filter: filter.clone(),
                    defaults: defaults.clone(),
                    field_map: field_map.clone(),
                });
            }
            None | Some(CollectionResolution::CreateDefault) => {}
        }
    }

    // Pass 2: plan CreateDefault (reusing an existing binding for this same app
    // if upgrading, otherwise claiming `<name>` or `<app_ns>_<name>`).
    for (idx, spec) in normalized.iter().enumerate() {
        if actions[idx].is_some() {
            continue;
        }
        if let Some(prev) = resolve_binding_conn(conn, app_id, &spec.name, None)? {
            if existing_names.contains(&prev.target_collection) {
                actions[idx] = Some(PlannedAction::Bind {
                    target_collection: prev.target_collection,
                    filter: prev.filter,
                    defaults: prev.defaults,
                    field_map: prev.field_map,
                });
                continue;
            }
        }
        let target_name = if taken_names.insert(spec.name.clone()) {
            spec.name.clone()
        } else {
            let name = sanitized_prefixed_name(app_id, &spec.name, &taken_names);
            taken_names.insert(name.clone());
            name
        };
        actions[idx] = Some(PlannedAction::Create {
            spec: spec.clone(),
            target_name,
        });
    }

    // Build local-to-target mapping for rewriting cross-references within the batch.
    let mut local_to_target: HashMap<String, String> = HashMap::with_capacity(normalized.len());
    let mut new_collection_names: HashSet<String> = HashSet::new();
    for (spec, action) in normalized.iter().zip(actions.iter()) {
        match action.as_ref().expect("planned") {
            PlannedAction::Create { target_name, .. } => {
                local_to_target.insert(spec.name.clone(), target_name.clone());
                new_collection_names.insert(target_name.clone());
            }
            PlannedAction::Bind {
                target_collection, ..
            } => {
                local_to_target.insert(spec.name.clone(), target_collection.clone());
            }
        }
    }

    // Pass 3: rewrite references, validate, and insert new collections.
    let now = timefmt::now();
    for action in &actions {
        if let Some(PlannedAction::Create { spec, target_name }) = action {
            let mut created = spec.clone();
            created.name = target_name.clone();
            for field in &mut created.fields {
                rewrite_kind_refs(&mut field.kind, &local_to_target);
            }
            let created = schema::normalize_collection_spec(&created)?;
            for target in schema::reference_targets(&created) {
                let ok = target == "people"
                    || target == "blobs"
                    || existing_names.contains(target)
                    || new_collection_names.contains(target);
                if !ok {
                    return Err(Error::invalid(format!(
                        "collection \"{}\" references unknown collection \"{target}\"",
                        created.name
                    )));
                }
            }
            let fields_json = serde_json::to_string(&created.fields)
                .map_err(|e| Error::Internal(format!("can't serialize fields: {e}")))?;
            conn.execute(
                "INSERT INTO collections (name, type_name, id_prefix, description, fields, created_by, create_time, update_time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    created.name,
                    created.type_name,
                    created.id_prefix,
                    created.description,
                    fields_json,
                    actor,
                    now,
                    now
                ],
            )?;
        }
    }

    // Pass 4: upsert bindings for every declared collection.
    let mut out = Vec::with_capacity(normalized.len());
    for (spec, action) in normalized.iter().zip(actions) {
        let nb = match action.expect("planned") {
            PlannedAction::Create { target_name, .. } => NewBinding {
                app_id: app_id.to_string(),
                app_collection: spec.name.clone(),
                schema_version,
                target_collection: target_name,
                filter: None,
                defaults: Map::new(),
                field_map: BTreeMap::new(),
            },
            PlannedAction::Bind {
                target_collection,
                filter,
                defaults,
                field_map,
            } => NewBinding {
                app_id: app_id.to_string(),
                app_collection: spec.name.clone(),
                schema_version,
                target_collection,
                filter,
                defaults,
                field_map,
            },
        };
        out.push(upsert_binding_conn(conn, nb)?);
    }

    Ok(out)
}

impl store::Store {
    /// Persists an app's declared collections for a given `schema_version`.
    pub fn save_app_schema(
        &self,
        app_id: &str,
        schema_version: u32,
        collections: &[Collection],
    ) -> Result<()> {
        save_app_schema_conn(&self.conn(), app_id, schema_version, collections)
    }

    /// Reads an app's stored schema for a specific version, or its latest version when `version` is `None`.
    pub fn app_schema(
        &self,
        app_id: &str,
        version: Option<u32>,
    ) -> Result<Option<AppSchemaRecord>> {
        let conn = self.conn();
        let row: Option<(String, u32, String, String)> = match version {
            Some(v) => conn
                .query_row(
                    "SELECT app_id, schema_version, collections, create_time
                     FROM app_schemas WHERE app_id = ?1 AND schema_version = ?2",
                    params![app_id, v],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?,
            None => conn
                .query_row(
                    "SELECT app_id, schema_version, collections, create_time
                     FROM app_schemas WHERE app_id = ?1
                     ORDER BY schema_version DESC LIMIT 1",
                    params![app_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?,
        };
        match row {
            None => Ok(None),
            Some((app_id, schema_version, collections_raw, create_time)) => {
                let collections: Vec<Collection> = serde_json::from_str(&collections_raw)
                    .map_err(|e| {
                        Error::Internal(format!("stored app_schemas JSON is invalid: {e}"))
                    })?;
                Ok(Some(AppSchemaRecord {
                    app_id,
                    schema_version,
                    collections,
                    create_time,
                }))
            }
        }
    }

    /// Creates or updates a binding `(app_id, app_collection, schema_version) -> target_collection`.
    pub fn upsert_binding(&self, b: NewBinding) -> Result<Binding> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let binding = upsert_binding_conn(&tx, b)?;
        tx.commit()?;
        Ok(binding)
    }

    /// Resolves a binding for `(app_id, app_collection)` at an exact `schema_version`,
    /// or the latest schema version when `schema_version` is `None`.
    pub fn resolve_binding(
        &self,
        app_id: &str,
        app_collection: &str,
        schema_version: Option<u32>,
    ) -> Result<Option<Binding>> {
        resolve_binding_conn(&self.conn(), app_id, app_collection, schema_version)
    }

    /// Lists bindings, optionally filtered by `app_id` and/or `target_collection`.
    pub fn bindings(
        &self,
        app_id: Option<&str>,
        target_collection: Option<&str>,
    ) -> Result<Vec<Binding>> {
        let conn = self.conn();
        let mut out = Vec::new();
        match (app_id, target_collection) {
            (Some(a), Some(t)) => {
                let mut stmt = conn.prepare(
                    "SELECT id, app_id, app_collection, schema_version, target_collection,
                            filter, defaults, field_map, create_time, update_time
                     FROM app_collection_bindings
                     WHERE app_id = ?1 AND target_collection = ?2
                     ORDER BY app_id ASC, app_collection ASC, schema_version DESC",
                )?;
                let rows = stmt.query_map(params![a, t], row_to_binding)?;
                for row in rows {
                    out.push(row??);
                }
            }
            (Some(a), None) => {
                let mut stmt = conn.prepare(
                    "SELECT id, app_id, app_collection, schema_version, target_collection,
                            filter, defaults, field_map, create_time, update_time
                     FROM app_collection_bindings
                     WHERE app_id = ?1
                     ORDER BY app_id ASC, app_collection ASC, schema_version DESC",
                )?;
                let rows = stmt.query_map(params![a], row_to_binding)?;
                for row in rows {
                    out.push(row??);
                }
            }
            (None, Some(t)) => {
                let mut stmt = conn.prepare(
                    "SELECT id, app_id, app_collection, schema_version, target_collection,
                            filter, defaults, field_map, create_time, update_time
                     FROM app_collection_bindings
                     WHERE target_collection = ?1
                     ORDER BY app_id ASC, app_collection ASC, schema_version DESC",
                )?;
                let rows = stmt.query_map(params![t], row_to_binding)?;
                for row in rows {
                    out.push(row??);
                }
            }
            (None, None) => {
                let mut stmt = conn.prepare(
                    "SELECT id, app_id, app_collection, schema_version, target_collection,
                            filter, defaults, field_map, create_time, update_time
                     FROM app_collection_bindings
                     ORDER BY app_id ASC, app_collection ASC, schema_version DESC",
                )?;
                let rows = stmt.query_map([], row_to_binding)?;
                for row in rows {
                    out.push(row??);
                }
            }
        }
        Ok(out)
    }

    /// Deletes a single binding by its ID.
    pub fn delete_binding(&self, id: &str) -> Result<()> {
        let n = self
            .conn()
            .execute("DELETE FROM app_collection_bindings WHERE id = ?1", [id])?;
        if n == 0 {
            return Err(Error::NotFound(format!("no binding named \"{id}\"")));
        }
        Ok(())
    }

    /// Lists active bindings for an app at an exact `schema_version`, or the
    /// highest `schema_version` per `app_collection` when `schema_version` is `None`.
    pub fn active_bindings_for_app(
        &self,
        app_id: &str,
        schema_version: Option<u32>,
    ) -> Result<Vec<Binding>> {
        let conn = self.conn();
        let mut out = Vec::new();
        match schema_version {
            Some(ver) => {
                let mut stmt = conn.prepare(
                    "SELECT id, app_id, app_collection, schema_version, target_collection,
                            filter, defaults, field_map, create_time, update_time
                     FROM app_collection_bindings
                     WHERE app_id = ?1 AND schema_version = ?2
                     ORDER BY app_collection ASC",
                )?;
                let rows = stmt.query_map(params![app_id, ver], row_to_binding)?;
                for row in rows {
                    out.push(row??);
                }
            }
            None => {
                let mut stmt = conn.prepare(
                    "SELECT b.id, b.app_id, b.app_collection, b.schema_version, b.target_collection,
                            b.filter, b.defaults, b.field_map, b.create_time, b.update_time
                     FROM app_collection_bindings b
                     WHERE b.app_id = ?1
                       AND b.schema_version = (
                           SELECT MAX(b2.schema_version)
                           FROM app_collection_bindings b2
                           WHERE b2.app_id = b.app_id AND b2.app_collection = b.app_collection
                       )
                     ORDER BY b.app_collection ASC",
                )?;
                let rows = stmt.query_map(params![app_id], row_to_binding)?;
                for row in rows {
                    out.push(row??);
                }
            }
        }
        Ok(out)
    }

    /// Transactionally provisions household collections and bindings for an app's declared schema.
    pub fn provision_app_collections(
        &self,
        app_id: &str,
        schema_version: u32,
        collections: &[Collection],
        resolutions: &HashMap<String, CollectionResolution>,
        actor: &str,
    ) -> Result<Vec<Binding>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let bindings = provision_app_collections_conn(
            &tx,
            app_id,
            schema_version,
            collections,
            resolutions,
            actor,
        )?;
        tx.commit()?;
        Ok(bindings)
    }
}

// ---------------------------------------------------------------------------
// Pure Runtime Binding Translation Engine (Task 03)
// ---------------------------------------------------------------------------

const ENVELOPE_KEYS: &[&str] = &[
    "path",
    "id",
    "owner",
    "create_time",
    "update_time",
    "delete_time",
    "etag",
];

fn is_envelope_key(key: &str) -> bool {
    ENVELOPE_KEYS.contains(&key)
}

fn is_system_filter_root(seg: &str) -> bool {
    matches!(
        seg,
        "id" | "owner" | "create_time" | "update_time" | "delete_time" | "ext"
    )
}

fn get_dotted<'a>(map: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    let first = parts.next()?;
    let mut cur = map.get(first)?;
    for seg in parts {
        cur = cur.as_object()?.get(seg)?;
    }
    Some(cur)
}

fn set_dotted(root: &mut Map<String, Value>, path: &str, value: Value, only_if_missing: bool) {
    let segments: Vec<&str> = path.split('.').collect();
    if segments.is_empty() {
        return;
    }
    let mut cur = root;
    for seg in &segments[..segments.len() - 1] {
        let entry = cur
            .entry((*seg).to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        cur = entry.as_object_mut().expect("object");
    }
    let leaf = segments[segments.len() - 1];
    if only_if_missing && cur.contains_key(leaf) {
        return;
    }
    cur.insert(leaf.to_string(), value);
}

fn merge_nested_objects(dst: &mut Map<String, Value>, src: Map<String, Value>, overwrite: bool) {
    for (k, v) in src {
        match (dst.get_mut(&k), v) {
            (Some(Value::Object(existing)), Value::Object(incoming)) => {
                merge_nested_objects(existing, incoming, overwrite);
            }
            (Some(_), _) if !overwrite => {}
            (_, val) => {
                dst.insert(k, val);
            }
        }
    }
}

fn remove_dotted(map: &mut Map<String, Value>, segments: &[&str]) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    if rest.is_empty() {
        map.remove(*first);
        return;
    }
    let mut empty_child = false;
    if let Some(Value::Object(child)) = map.get_mut(*first) {
        remove_dotted(child, rest);
        empty_child = child.is_empty();
    }
    if empty_child {
        map.remove(*first);
    }
}

/// Translates an incoming app write payload (`POST` or `PATCH`) from the app's
/// local schema into the target household collection's shape.
///
/// - Mapped fields follow `binding.field_map` (either top-level `"target_field"`
///   or `"ext.<ns>.<k>"`).
/// - Unmapped non-reserved fields not present on `target_schema` spill into
///   `ext.<sanitized_app_namespace>.<field>`.
/// - On `is_create == true`, missing keys are filled from `binding.defaults`.
/// - On `is_create == false` (`PATCH`), `Value::Null` values (including inside
///   `ext.<ns>.<k>`) are preserved so RFC 7396 JSON Merge Patch field deletion
///   propagates cleanly.
pub fn translate_write_body(
    binding: &Binding,
    app_namespace: &str,
    body: Value,
    is_create: bool,
    target_schema: Option<&Collection>,
) -> Result<Value> {
    let mut input = match body {
        Value::Object(m) => m,
        _ => {
            return Err(Error::invalid(if is_create {
                "a resource must be a JSON object"
            } else {
                "an update must be a JSON object"
            }))
        }
    };
    let ns = sanitize_namespace(app_namespace);
    let mut out = Map::new();

    // Process explicit `ext` first so mapped/spilled `ext.*` keys merge cleanly with it.
    if let Some(ext_val) = input.remove("ext") {
        out.insert("ext".to_string(), ext_val);
    }

    for (key, value) in input {
        if is_envelope_key(&key) {
            out.insert(key, value);
            continue;
        }
        if let Some(target_path) = binding.field_map.get(&key) {
            if target_path.starts_with("ext.") {
                if is_create && value.is_null() {
                    continue;
                }
                set_dotted(&mut out, target_path, value, false);
            } else {
                out.insert(target_path.clone(), value);
            }
            continue;
        }
        let target_has_field = target_schema
            .map(|t| t.fields.iter().any(|f| f.name == key))
            .unwrap_or(true);
        if target_has_field {
            out.insert(key, value);
        } else {
            if is_create && value.is_null() {
                continue;
            }
            let spill_path = format!("ext.{ns}.{key}");
            set_dotted(&mut out, &spill_path, value, false);
        }
    }

    if is_create {
        for (def_key, def_val) in &binding.defaults {
            if def_key.starts_with("ext.") && is_valid_ext_target(def_key) {
                set_dotted(&mut out, def_key, def_val.clone(), true);
            } else if def_key == "ext" {
                if let Value::Object(def_ext) = def_val {
                    match out.get_mut("ext") {
                        Some(Value::Object(existing)) => {
                            merge_nested_objects(existing, def_ext.clone(), false);
                        }
                        None => {
                            out.insert("ext".to_string(), Value::Object(def_ext.clone()));
                        }
                        _ => {}
                    }
                }
            } else if !out.contains_key(def_key) {
                out.insert(def_key.clone(), def_val.clone());
            }
        }
    }

    Ok(Value::Object(out))
}

fn project_data(
    binding: &Binding,
    app_namespace: &str,
    data: &Map<String, Value>,
    app_schema: Option<&Collection>,
) -> Map<String, Value> {
    let ns = sanitize_namespace(app_namespace);
    let mut out = Map::new();
    let mut consumed_top: HashSet<&str> = HashSet::new();
    let mut consumed_ext: Vec<String> = Vec::new();

    // 1. Inverse of `field_map`.
    for (app_field, target_path) in &binding.field_map {
        if target_path.starts_with("ext.") {
            consumed_ext.push(target_path.clone());
            if let Some(val) = get_dotted(data, target_path) {
                out.insert(app_field.clone(), val.clone());
            }
        } else {
            consumed_top.insert(target_path.as_str());
            if let Some(val) = data.get(target_path) {
                out.insert(app_field.clone(), val.clone());
            }
        }
    }

    // 2. Unmapped fields: either driven by the app's declared schema (including
    //    lifting spilled `ext.<ns>.<field>` back to top-level) or preserving
    //    unconsumed top-level fields when no app schema is stored.
    if let Some(schema) = app_schema {
        for field in &schema.fields {
            if binding.field_map.contains_key(&field.name) || out.contains_key(&field.name) {
                continue;
            }
            if !consumed_top.contains(field.name.as_str()) {
                if let Some(val) = data.get(&field.name) {
                    out.insert(field.name.clone(), val.clone());
                    continue;
                }
            }
            let spill_path = format!("ext.{ns}.{}", field.name);
            if let Some(val) = get_dotted(data, &spill_path) {
                out.insert(field.name.clone(), val.clone());
                consumed_ext.push(spill_path);
            }
        }
    } else {
        for (k, v) in data {
            if k == "ext" || consumed_top.contains(k.as_str()) || out.contains_key(k) {
                continue;
            }
            out.insert(k.clone(), v.clone());
        }
    }

    // 3. Preserve any unconsumed `ext` namespaces/keys, pruning empty objects.
    if let Some(Value::Object(ext_map)) = data.get("ext") {
        let mut remaining_ext = ext_map.clone();
        for ext_path in &consumed_ext {
            if let Some(rest) = ext_path.strip_prefix("ext.") {
                let segments: Vec<&str> = rest.split('.').collect();
                remove_dotted(&mut remaining_ext, &segments);
            }
        }
        if !remaining_ext.is_empty() {
            out.insert("ext".to_string(), Value::Object(remaining_ext));
        }
    }

    out
}

/// Projects a household `Resource` back into the app's bound collection shape,
/// rewriting `collection` (and therefore `path()`) while keeping `id`, `owner`,
/// `revision`/`etag`, `create_time`, `update_time`, and `delete_time` intact.
pub fn project_record(
    binding: &Binding,
    app_namespace: &str,
    mut record: store::Resource,
    app_schema: Option<&Collection>,
) -> store::Resource {
    record.data = project_data(binding, app_namespace, &record.data, app_schema);
    record.collection = binding.app_collection.clone();
    record
}

/// Projects a serialized record snapshot JSON object (from `changes` or
/// `revisions`) into the app's bound collection shape, rewriting `path` to
/// `{app_collection}/{id}` and preserving all envelope fields (`id`, `owner`,
/// `create_time`, `update_time`, `delete_time`, `etag`).
pub fn project_snapshot(
    binding: &Binding,
    app_namespace: &str,
    snapshot: Value,
    app_schema: Option<&Collection>,
) -> Value {
    let Value::Object(mut raw) = snapshot else {
        return snapshot;
    };
    let mut envelope = Map::new();
    for key in ENVELOPE_KEYS {
        if let Some(val) = raw.remove(*key) {
            envelope.insert((*key).to_string(), val);
        }
    }
    let mut out = project_data(binding, app_namespace, &raw, app_schema);
    if let Some(id) = envelope.get("id").and_then(Value::as_str) {
        envelope.insert(
            "path".to_string(),
            Value::String(format!("{}/{id}", binding.app_collection)),
        );
    }
    for (k, v) in envelope {
        out.insert(k, v);
    }
    Value::Object(out)
}

fn translate_field_path(
    binding: &Binding,
    app_namespace: &str,
    path: &str,
    target_schema: Option<&Collection>,
) -> String {
    if let Some(mapped) = binding.field_map.get(path) {
        return mapped.clone();
    }
    let (first, rest) = match path.split_once('.') {
        Some((f, r)) => (f, Some(r)),
        None => (path, None),
    };
    if let Some(mapped_first) = binding.field_map.get(first) {
        return match rest {
            Some(r) => format!("{mapped_first}.{r}"),
            None => mapped_first.clone(),
        };
    }
    if is_system_filter_root(first) {
        return path.to_string();
    }
    if let Some(target) = target_schema {
        if !target.fields.iter().any(|f| f.name == first) {
            let ns = sanitize_namespace(app_namespace);
            return format!("ext.{ns}.{path}");
        }
    }
    path.to_string()
}

/// Rewrites an app's incoming CEL filter through `binding.field_map` (and
/// unmapped app-only field spillover to `ext.<ns>.*`) using AST-aware CEL
/// rewriting, then combines it with `binding.filter` via `&&`.
pub fn translate_filter(
    binding: &Binding,
    app_namespace: &str,
    app_filter: Option<&str>,
    target_schema: Option<&Collection>,
) -> Result<Option<String>> {
    let binding_filter = binding
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let translated_app = match app_filter.map(str::trim).filter(|s| !s.is_empty()) {
        Some(af) => {
            let rewritten = filter::rewrite(af, |path| {
                Ok(translate_field_path(
                    binding,
                    app_namespace,
                    path,
                    target_schema,
                ))
            })?;
            if rewritten.is_empty() {
                None
            } else {
                Some(rewritten)
            }
        }
        None => None,
    };
    Ok(match (binding_filter, translated_app) {
        (Some(bf), Some(af)) => Some(format!("({bf}) && ({af})")),
        (Some(bf), None) => Some(bf.to_string()),
        (None, Some(af)) => Some(af),
        (None, None) => None,
    })
}

/// Rewrites a comma-separated `order_by` clause (preserving `-` descending
/// prefixes and system fields) through `binding.field_map` and unmapped
/// `ext.<ns>.*` spillover.
pub fn translate_order_by(
    binding: &Binding,
    app_namespace: &str,
    order_by: Option<&str>,
    target_schema: Option<&Collection>,
) -> Option<String> {
    let spec = order_by.map(str::trim).filter(|s| !s.is_empty())?;
    let parts: Vec<String> = spec
        .split(',')
        .map(|raw| {
            let item = raw.trim();
            let (desc, field) = match item.strip_prefix('-') {
                Some(f) => (true, f),
                None => (false, item),
            };
            let mapped = if filter::check_path(field).is_ok() {
                translate_field_path(binding, app_namespace, field, target_schema)
            } else {
                field.to_string()
            };
            if desc {
                format!("-{mapped}")
            } else {
                mapped
            }
        })
        .collect();
    Some(parts.join(", "))
}

/// Evaluates `binding.filter` (if set) in-memory against a `Resource`.
pub fn record_matches_binding(binding: &Binding, record: &store::Resource) -> Result<bool> {
    match binding
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => Ok(true),
        Some(expr) => filter::eval_str(expr, record),
    }
}

/// Evaluates `binding.filter` (if set) in-memory against a serialized JSON
/// snapshot (e.g. from `changes` or `revisions`).
pub fn snapshot_matches_binding(binding: &Binding, snapshot: &Value) -> Result<bool> {
    match binding
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => Ok(true),
        Some(expr) => filter::eval_str(expr, snapshot),
    }
}

// ---------------------------------------------------------------------------
// Schema Overlap Detection (Task 04)
// ---------------------------------------------------------------------------

/// A detected overlap between an app's declared collection and an existing
/// household collection, with a ready-to-use `field_map` and a plain-language
/// summary for the household admin.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverlapSuggestion {
    pub app_collection: String,
    pub target_collection: String,
    pub score: f64,
    pub reason: String,
    pub field_map: BTreeMap<String, String>,
    pub summary: String,
}

const OVERLAP_THRESHOLD: f64 = 0.45;

const COLLECTION_SYNONYM_GROUPS: &[&[&str]] = &[
    &[
        "task",
        "chore",
        "todo",
        "to_do",
        "action",
        "errand",
        "checklist",
        "reminder",
    ],
    &[
        "grocery",
        "grocery_item",
        "shopping",
        "shopping_item",
        "shopping_list",
        "pantry",
        "pantry_item",
    ],
    &["recipe", "meal", "dish", "cookbook"],
    &[
        "event",
        "calendar",
        "calendar_event",
        "appointment",
        "schedule",
    ],
    &["photo", "picture", "image", "snapshot", "album_item"],
    &[
        "receipt",
        "expense",
        "purchase",
        "bill",
        "invoice",
        "transaction",
        "spending",
    ],
    &["note", "document", "doc", "memo", "journal", "page"],
    &["place", "location", "spot", "address", "venue"],
    &["med", "medication", "medicine", "prescription", "dose"],
    &["book", "reading", "library_item"],
    &["workout", "exercise", "run", "fitness"],
];

const FIELD_SYNONYM_GROUPS: &[(&str, bool, &[&str])] = &[
    // (group_name, is_generic, synonyms)
    (
        "title",
        true,
        &[
            "title", "name", "label", "subject", "heading", "summary", "item", "task", "chore",
        ],
    ),
    (
        "notes",
        true,
        &[
            "notes",
            "note",
            "description",
            "desc",
            "body",
            "details",
            "caption",
            "comment",
            "memo",
            "instructions",
            "directions",
            "steps",
        ],
    ),
    (
        "tags",
        true,
        &["tags", "tag", "labels", "categories", "keywords"],
    ),
    (
        "done",
        false,
        &[
            "done",
            "completed",
            "complete",
            "checked",
            "finished",
            "is_done",
            "bought",
            "purchased",
        ],
    ),
    (
        "due",
        false,
        &[
            "due",
            "due_time",
            "due_date",
            "deadline",
            "scheduled_time",
            "when",
            "start_time",
            "event_time",
            "date",
        ],
    ),
    ("end", false, &["end", "end_time", "finish_time"]),
    (
        "amount",
        false,
        &["amount", "total", "price", "cost", "subtotal", "value"],
    ),
    (
        "photo",
        false,
        &[
            "photo",
            "blob",
            "image",
            "picture",
            "file",
            "attachment",
            "media",
        ],
    ),
    (
        "list",
        false,
        &[
            "list", "category", "group", "aisle", "section", "bucket", "folder", "kind", "type",
        ],
    ),
    (
        "quantity",
        false,
        &["quantity", "qty", "count", "servings", "portions"],
    ),
    (
        "assignee",
        false,
        &["assignee", "assigned_to", "person", "member", "author"],
    ),
    (
        "merchant",
        false,
        &["merchant", "store", "vendor", "shop", "payee"],
    ),
    ("ingredients", false, &["ingredients"]),
    ("url", false, &["url", "link", "source_url", "website"]),
    ("location", false, &["location", "place", "address"]),
];

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "has", "have", "in", "is",
    "it", "its", "of", "on", "or", "our", "that", "the", "their", "this", "to", "with", "your",
];

fn singularize_word(word: &str) -> String {
    let w = word.to_ascii_lowercase();
    if w.len() > 4 && w.ends_with("ies") {
        return format!("{}y", &w[..w.len() - 3]);
    }
    if w.len() > 4
        && (w.ends_with("ches")
            || w.ends_with("shes")
            || w.ends_with("xes")
            || w.ends_with("zes")
            || w.ends_with("sses"))
    {
        return w[..w.len() - 2].to_string();
    }
    if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") && !w.ends_with("us") {
        return w[..w.len() - 1].to_string();
    }
    w
}

fn singularize_ident(ident: &str) -> String {
    let parts: Vec<String> = ident
        .split('_')
        .filter(|p| !p.is_empty())
        .map(singularize_word)
        .collect();
    parts.join("_")
}

fn tokenize_text(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 3)
        .map(singularize_word)
        .filter(|w| !STOP_WORDS.contains(&w.as_str()))
        .collect()
}

fn collection_synonym_group(name: &str) -> Option<(usize, bool)> {
    let norm = singularize_ident(name);
    for (idx, group) in COLLECTION_SYNONYM_GROUPS.iter().enumerate() {
        if group.contains(&norm.as_str()) {
            return Some((idx, true));
        }
    }
    // Check last noun token (e.g. `family_chores` -> `chore`)
    if let Some(last) = norm.rsplit('_').next() {
        for (idx, group) in COLLECTION_SYNONYM_GROUPS.iter().enumerate() {
            if group.contains(&last) {
                return Some((idx, false));
            }
        }
    }
    None
}

fn field_synonym_group(name: &str) -> Option<(usize, bool)> {
    let lower = name.to_ascii_lowercase();
    let sing = singularize_ident(&lower);
    for (idx, (_, is_generic, group)) in FIELD_SYNONYM_GROUPS.iter().enumerate() {
        if group.contains(&lower.as_str()) || group.contains(&sing.as_str()) {
            return Some((idx, *is_generic));
        }
    }
    None
}

fn name_similarity(a: &str, b: &str) -> (f64, &'static str) {
    let a_low = a.to_ascii_lowercase();
    let b_low = b.to_ascii_lowercase();
    if a_low == b_low {
        return (1.0, "exact collection name match");
    }
    let a_sing = singularize_ident(&a_low);
    let b_sing = singularize_ident(&b_low);
    if a_sing == b_sing {
        return (0.98, "matching collection name");
    }
    if let (Some((ga, direct_a)), Some((gb, direct_b))) = (
        collection_synonym_group(&a_low),
        collection_synonym_group(&b_low),
    ) {
        if ga == gb {
            let score = if direct_a && direct_b { 0.85 } else { 0.78 };
            return (score, "similar collection type");
        }
    }
    let a_tokens: HashSet<String> = a_sing
        .split('_')
        .filter(|s| s.len() >= 3)
        .map(str::to_string)
        .collect();
    let b_tokens: HashSet<String> = b_sing
        .split('_')
        .filter(|s| s.len() >= 3)
        .map(str::to_string)
        .collect();
    if !a_tokens.is_empty() && !b_tokens.is_empty() {
        let shared = a_tokens.intersection(&b_tokens).count();
        if shared > 0 {
            let union = a_tokens.union(&b_tokens).count();
            let jaccard = shared as f64 / union as f64;
            let containment = shared as f64 / a_tokens.len().min(b_tokens.len()) as f64;
            let score = (0.45 + 0.30 * jaccard.max(containment * 0.85)).min(0.75);
            return (score, "overlapping collection name");
        }
    }
    (0.0, "")
}

/// Returns `(compatible, exact_kind)` for mapping an app field to a target field.
fn kinds_compatible(a: &schema::Kind, b: &schema::Kind) -> (bool, bool) {
    use schema::Kind;
    match (a, b) {
        (Kind::String, Kind::String)
        | (Kind::Number, Kind::Number)
        | (Kind::Bool, Kind::Bool)
        | (Kind::Timestamp, Kind::Timestamp)
        | (Kind::Money, Kind::Money) => (true, true),
        (Kind::Enum { .. }, Kind::Enum { .. }) => (true, true),
        (Kind::String, Kind::Enum { .. }) | (Kind::Enum { .. }, Kind::String) => (true, false),
        (Kind::Reference { collection: c1 }, Kind::Reference { collection: c2 }) => {
            (c1 == c2, c1 == c2)
        }
        (Kind::Array { of: a }, Kind::Array { of: b }) => kinds_compatible(a, b),
        (Kind::Object { .. }, Kind::Object { .. }) => (true, true),
        _ => (false, false),
    }
}

/// Returns `(field_score, is_non_generic)` if `app_field` can map onto `target_field`.
fn field_similarity(app_field: &schema::Field, target_field: &schema::Field) -> Option<(f64, bool)> {
    let (compat, exact_kind) = kinds_compatible(&app_field.kind, &target_field.kind);
    if !compat {
        return None;
    }
    let kind_factor = if exact_kind { 1.0 } else { 0.85 };
    let a_low = app_field.name.to_ascii_lowercase();
    let b_low = target_field.name.to_ascii_lowercase();

    if a_low == b_low {
        let non_generic = field_synonym_group(&a_low).is_none_or(|(_, g)| !g);
        return Some((1.0 * kind_factor, non_generic));
    }
    if singularize_ident(&a_low) == singularize_ident(&b_low) {
        let non_generic = field_synonym_group(&a_low).is_none_or(|(_, g)| !g);
        return Some((0.90 * kind_factor, non_generic));
    }
    if let (Some((ga, gen_a)), Some((gb, _))) =
        (field_synonym_group(&a_low), field_synonym_group(&b_low))
    {
        if ga == gb {
            return Some((0.80 * kind_factor, !gen_a));
        }
    }

    // Description overlap between compatible fields.
    if !app_field.description.is_empty() || !target_field.description.is_empty() {
        let mut a_desc = tokenize_text(&app_field.description);
        for tok in tokenize_text(&app_field.name) {
            a_desc.insert(tok);
        }
        let mut b_desc = tokenize_text(&target_field.description);
        for tok in tokenize_text(&target_field.name) {
            b_desc.insert(tok);
        }
        let shared = a_desc.intersection(&b_desc).count();
        if shared >= 2 {
            let union = a_desc.union(&b_desc).count().max(1);
            let score = (0.50 + 0.20 * (shared as f64 / union as f64)).min(0.65) * kind_factor;
            return Some((score, true));
        }
    }
    None
}

fn build_overlap_summary(
    target_collection: &str,
    matched_pairs: &[(String, String)],
    extra_fields: &[String],
) -> String {
    let mut parts = Vec::new();
    if !matched_pairs.is_empty() {
        let mapped: Vec<String> = matched_pairs
            .iter()
            .map(|(a, t)| {
                if a == t {
                    a.clone()
                } else {
                    format!("{a} -> {t}")
                }
            })
            .collect();
        parts.push(mapped.join(", "));
    }
    if !extra_fields.is_empty() {
        parts.push(format!("extra fields: {}", extra_fields.join(", ")));
    }
    if parts.is_empty() {
        format!("Matches existing \"{target_collection}\" collection.")
    } else {
        format!(
            "Shares existing \"{target_collection}\" ({}).",
            parts.join("; ")
        )
    }
}

fn evaluate_overlap(
    app_ns: &str,
    app_coll: &Collection,
    target: &Collection,
) -> Option<OverlapSuggestion> {
    let (n_score, n_reason) = name_similarity(&app_coll.name, &target.name);
    let (t_score, t_reason) = name_similarity(&app_coll.type_name, &target.type_name);
    let t_weighted = t_score * 0.96;
    let (name_score, name_reason) = if t_weighted > n_score {
        (t_weighted, t_reason)
    } else {
        (n_score, n_reason)
    };

    // Rank all compatible (app_field, target_field) candidate matches.
    let mut candidates: Vec<(f64, bool, usize, usize)> = Vec::new();
    for (ai, af) in app_coll.fields.iter().enumerate() {
        for (ti, tf) in target.fields.iter().enumerate() {
            if let Some((fscore, non_generic)) = field_similarity(af, tf) {
                if fscore >= 0.50 {
                    candidates.push((fscore, non_generic, ai, ti));
                }
            }
        }
    }
    candidates.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| app_coll.fields[a.2].name.cmp(&app_coll.fields[b.2].name))
            .then_with(|| target.fields[a.3].name.cmp(&target.fields[b.3].name))
    });

    let mut used_app: HashSet<usize> = HashSet::new();
    let mut used_target: HashSet<usize> = HashSet::new();
    let mut matched_score_sum = 0.0f64;
    let mut non_generic_matches = 0usize;
    let mut matched_by_app: HashMap<usize, usize> = HashMap::new();

    for (fscore, non_generic, ai, ti) in candidates {
        if used_app.contains(&ai) || used_target.contains(&ti) {
            continue;
        }
        used_app.insert(ai);
        used_target.insert(ti);
        matched_score_sum += fscore;
        if non_generic {
            non_generic_matches += 1;
        }
        matched_by_app.insert(ai, ti);
    }

    let app_field_count = app_coll.fields.len().max(1);
    let field_ratio = matched_score_sum / app_field_count as f64;
    let matched_count = matched_by_app.len();

    // Collection description bonus if descriptions share meaningful domain words.
    let desc_bonus = if !app_coll.description.is_empty() && !target.description.is_empty() {
        let a_tok = tokenize_text(&app_coll.description);
        let b_tok = tokenize_text(&target.description);
        let shared = a_tok.intersection(&b_tok).count();
        if shared >= 2 {
            0.15
        } else {
            0.0
        }
    } else {
        0.0
    };

    // Guard against false positives when names don't match and only generic fields match.
    let mut score = if name_score > 0.0 {
        0.55 * name_score + 0.45 * field_ratio + desc_bonus
    } else if matched_count >= 2 && field_ratio >= 0.65 && (non_generic_matches >= 1 || matched_count >= 3) {
        (field_ratio * 0.75 + desc_bonus).min(0.85)
    } else {
        0.45 * field_ratio + desc_bonus
    };

    // Slightly penalize unmapped required target fields so better-fitting targets win.
    let unmapped_required = target
        .fields
        .iter()
        .enumerate()
        .filter(|(ti, f)| f.required && !used_target.contains(ti))
        .count();
    score = (score - 0.10 * unmapped_required as f64).clamp(0.0, 1.0);

    if score < OVERLAP_THRESHOLD {
        return None;
    }

    let mut field_map = BTreeMap::new();
    let mut matched_pairs = Vec::new();
    let mut extra_fields = Vec::new();

    for (ai, af) in app_coll.fields.iter().enumerate() {
        if let Some(&ti) = matched_by_app.get(&ai) {
            let target_name = target.fields[ti].name.clone();
            field_map.insert(af.name.clone(), target_name.clone());
            matched_pairs.push((af.name.clone(), target_name));
        } else {
            field_map.insert(af.name.clone(), format!("ext.{app_ns}.{}", af.name));
            extra_fields.push(af.name.clone());
        }
    }

    let reason = if name_score > 0.0 && matched_count > 0 {
        format!(
            "{name_reason} and {matched_count}/{} compatible fields",
            app_coll.fields.len()
        )
    } else if name_score > 0.0 {
        name_reason.to_string()
    } else {
        format!(
            "{matched_count}/{} compatible fields with \"{}\"",
            app_coll.fields.len(),
            target.name
        )
    };

    let summary = build_overlap_summary(&target.name, &matched_pairs, &extra_fields);

    Some(OverlapSuggestion {
        app_collection: app_coll.name.clone(),
        target_collection: target.name.clone(),
        score: (score * 1000.0).round() / 1000.0,
        reason,
        field_map,
        summary,
    })
}

/// Compares each declared collection against existing household collections
/// (skipping `"people"`), returning the best overlap suggestion per overlapping
/// declared collection with a ready-to-use `field_map` and plain-language summary.
pub fn suggest_overlaps(
    store: &store::Store,
    app_id: &str,
    declared: &[Collection],
) -> Result<Vec<OverlapSuggestion>> {
    if declared.is_empty() {
        return Ok(Vec::new());
    }
    let existing = store.collections()?;
    let candidates: Vec<&Collection> = existing.iter().filter(|c| c.name != "people").collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let app_ns = sanitize_namespace(app_id);
    let mut suggestions = Vec::new();
    for app_coll in declared {
        let mut best: Option<OverlapSuggestion> = None;
        for target in &candidates {
            if let Some(sug) = evaluate_overlap(&app_ns, app_coll, target) {
                let replace = match &best {
                    None => true,
                    Some(prev) => {
                        sug.score > prev.score
                            || (sug.score == prev.score
                                && sug.target_collection < prev.target_collection)
                    }
                };
                if replace {
                    best = Some(sug);
                }
            }
        }
        if let Some(sug) = best {
            suggestions.push(sug);
        }
    }
    suggestions.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.app_collection.cmp(&b.app_collection))
            .then_with(|| a.target_collection.cmp(&b.target_collection))
    });
    Ok(suggestions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Files;
    use crate::schema::{Field, Kind};
    use crate::Store;
    use serde_json::json;

    fn recipes_schema() -> Collection {
        Collection {
            name: "recipes".into(),
            type_name: "recipe".into(),
            id_prefix: "rp".into(),
            description: "Family recipes".into(),
            fields: vec![
                Field {
                    name: "title".into(),
                    kind: Kind::String,
                    required: true,
                    description: "Recipe title".into(),
                },
                Field {
                    name: "servings".into(),
                    kind: Kind::Number,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "author".into(),
                    kind: Kind::Reference {
                        collection: "people".into(),
                    },
                    required: false,
                    description: String::new(),
                },
            ],
        }
    }

    fn app_bundle(id: &str, version: &str, collections: Value, permissions: Value) -> Files {
        let manifest = json!({
            "manifest_version": 1,
            "id": id,
            "display_name": id,
            "version": version,
            "schema_version": 1,
            "permissions": permissions,
            "collections": collections,
            "pages": {"entry": "index.html"}
        });
        Files::from([
            ("manifest.json".into(), manifest.to_string().into_bytes()),
            ("index.html".into(), b"<h1>ok</h1>".to_vec()),
        ])
    }

    #[test]
    fn save_and_read_app_schema_versions() {
        let store = Store::open_in_memory().unwrap();
        let v1 = vec![recipes_schema()];
        store.save_app_schema("recipe-book", 1, &v1).unwrap();

        let mut v2_coll = recipes_schema();
        v2_coll.fields.push(Field {
            name: "prep_minutes".into(),
            kind: Kind::Number,
            required: false,
            description: String::new(),
        });
        store
            .save_app_schema("recipe-book", 2, std::slice::from_ref(&v2_coll))
            .unwrap();

        let latest = store.app_schema("recipe-book", None).unwrap().unwrap();
        assert_eq!(latest.schema_version, 2);
        assert_eq!(latest.collections.len(), 1);
        assert_eq!(latest.collections[0].fields.len(), 4);

        let first = store.app_schema("recipe-book", Some(1)).unwrap().unwrap();
        assert_eq!(first.schema_version, 1);
        assert_eq!(first.collections[0].fields.len(), 3);

        assert!(store.app_schema("missing-app", None).unwrap().is_none());
    }

    #[test]
    fn two_apps_declaring_recipes_create_default_zero_collision() {
        let store = Store::open_in_memory().unwrap();
        let b1 = store
            .provision_app_collections(
                "recipe-book",
                1,
                &[recipes_schema()],
                &HashMap::new(),
                "people/alex",
            )
            .unwrap();
        assert_eq!(b1.len(), 1);
        assert_eq!(b1[0].app_collection, "recipes");
        assert_eq!(b1[0].target_collection, "recipes");
        assert!(b1[0].path.starts_with("bindings/bd"));

        // Second app with hyphenated id also declares `recipes`.
        let b2 = store
            .provision_app_collections(
                "meal-planner",
                1,
                &[recipes_schema()],
                &HashMap::new(),
                "people/alex",
            )
            .unwrap();
        assert_eq!(b2.len(), 1);
        assert_eq!(b2[0].app_collection, "recipes");
        assert_eq!(b2[0].target_collection, "meal_planner_recipes");

        assert!(store.collection("recipes").is_ok());
        assert!(store.collection("meal_planner_recipes").is_ok());
        assert_eq!(
            store
                .resolve_binding("recipe-book", "recipes", None)
                .unwrap()
                .unwrap()
                .target_collection,
            "recipes"
        );
        assert_eq!(
            store
                .resolve_binding("meal-planner", "recipes", None)
                .unwrap()
                .unwrap()
                .target_collection,
            "meal_planner_recipes"
        );
    }

    #[test]
    fn sanitized_prefixed_name_respects_max_len_and_collisions() {
        let mut taken = HashSet::new();
        taken.insert("recipes".to_string());
        let long_app = "very-long-family-kitchen-meal-planner-application";
        let name1 = sanitized_prefixed_name(long_app, "recipes", &taken);
        assert!(name1.len() <= schema::MAX_IDENT_LEN);
        assert!(schema::validate_collection_name(&name1).is_ok());
        assert!(name1.ends_with("_recipes"));

        taken.insert(name1.clone());
        let name2 = sanitized_prefixed_name(long_app, "recipes", &taken);
        assert!(name2.len() <= schema::MAX_IDENT_LEN);
        assert!(schema::validate_collection_name(&name2).is_ok());
        assert_ne!(name1, name2);
        assert!(name2.ends_with("_2"));

        let long_coll = "a_very_long_collection_name_that_is_48_chars_xyz";
        assert_eq!(long_coll.len(), 48);
        let name3 = sanitized_prefixed_name("app-two", long_coll, &taken);
        assert!(name3.len() <= schema::MAX_IDENT_LEN);
        assert!(schema::validate_collection_name(&name3).is_ok());
    }

    #[test]
    fn bind_existing_and_create_separate_resolutions() {
        let store = Store::open_in_memory().unwrap();
        store
            .register_collection(&recipes_schema(), "people/alex")
            .unwrap();

        let mut field_map = BTreeMap::new();
        field_map.insert("name".into(), "title".into());
        field_map.insert("portions".into(), "servings".into());
        field_map.insert("rating".into(), "ext.chef_pro.rating".into());

        let mut defaults = Map::new();
        defaults.insert("servings".into(), json!(4));

        let mut resolutions = HashMap::new();
        resolutions.insert(
            "dishes".into(),
            CollectionResolution::BindExisting {
                target_collection: "recipes".into(),
                filter: Some(r#"servings >= 2"#.into()),
                defaults: defaults.clone(),
                field_map: field_map.clone(),
            },
        );
        resolutions.insert(
            "notes".into(),
            CollectionResolution::CreateSeparate {
                target_name: "kitchen_notes".into(),
            },
        );

        let declared = vec![
            Collection {
                name: "dishes".into(),
                type_name: "dish".into(),
                id_prefix: String::new(),
                description: String::new(),
                fields: vec![Field {
                    name: "name".into(),
                    kind: Kind::String,
                    required: true,
                    description: String::new(),
                }],
            },
            Collection {
                name: "notes".into(),
                type_name: "note".into(),
                id_prefix: String::new(),
                description: String::new(),
                fields: vec![
                    Field {
                        name: "body".into(),
                        kind: Kind::String,
                        required: true,
                        description: String::new(),
                    },
                    Field {
                        name: "dish".into(),
                        kind: Kind::Reference {
                            collection: "dishes".into(),
                        },
                        required: false,
                        description: String::new(),
                    },
                ],
            },
        ];

        let created = store
            .provision_app_collections("chef-pro", 1, &declared, &resolutions, "people/alex")
            .unwrap();
        assert_eq!(created.len(), 2);
        assert_eq!(created[0].app_collection, "dishes");
        assert_eq!(created[0].target_collection, "recipes");
        assert_eq!(created[0].filter.as_deref(), Some("servings >= 2"));
        assert_eq!(created[0].defaults, defaults);
        assert_eq!(created[0].field_map, field_map);

        assert_eq!(created[1].app_collection, "notes");
        assert_eq!(created[1].target_collection, "kitchen_notes");

        // Cross-reference inside `notes` was rewritten from `dishes` -> `recipes`!
        let kitchen_notes = store.collection("kitchen_notes").unwrap();
        assert_eq!(
            kitchen_notes.fields[1].kind,
            Kind::Reference {
                collection: "recipes".into()
            }
        );
    }

    #[test]
    fn cross_references_remapped_when_colliding_collection_is_prefixed() {
        let store = Store::open_in_memory().unwrap();
        // Existing `cookbooks` owned by another app.
        store
            .register_collection(
                &Collection {
                    name: "cookbooks".into(),
                    type_name: "cookbook".into(),
                    id_prefix: "cb".into(),
                    description: String::new(),
                    fields: vec![Field {
                        name: "title".into(),
                        kind: Kind::String,
                        required: true,
                        description: String::new(),
                    }],
                },
                "people/alex",
            )
            .unwrap();

        let declared = vec![
            Collection {
                name: "cookbooks".into(),
                type_name: "cookbook".into(),
                id_prefix: "cb".into(),
                description: String::new(),
                fields: vec![Field {
                    name: "title".into(),
                    kind: Kind::String,
                    required: true,
                    description: String::new(),
                }],
            },
            Collection {
                name: "recipes".into(),
                type_name: "recipe".into(),
                id_prefix: "rp".into(),
                description: String::new(),
                fields: vec![
                    Field {
                        name: "title".into(),
                        kind: Kind::String,
                        required: true,
                        description: String::new(),
                    },
                    Field {
                        name: "book".into(),
                        kind: Kind::Reference {
                            collection: "cookbooks".into(),
                        },
                        required: false,
                        description: String::new(),
                    },
                ],
            },
        ];

        let bindings = store
            .provision_app_collections("baking-club", 1, &declared, &HashMap::new(), "people/alex")
            .unwrap();
        assert_eq!(bindings[0].target_collection, "baking_club_cookbooks");
        assert_eq!(bindings[1].target_collection, "recipes");

        let recipes = store.collection("recipes").unwrap();
        assert_eq!(
            recipes.fields[1].kind,
            Kind::Reference {
                collection: "baking_club_cookbooks".into()
            }
        );
    }

    #[test]
    fn upsert_binding_rejects_invalid_target_cel_and_field_map() {
        let store = Store::open_in_memory().unwrap();
        store
            .register_collection(&recipes_schema(), "people/alex")
            .unwrap();

        // Missing target collection -> NotFound.
        let err = store
            .upsert_binding(NewBinding {
                app_id: "app1".into(),
                app_collection: "recipes".into(),
                schema_version: 1,
                target_collection: "nonexistent".into(),
                filter: None,
                defaults: Map::new(),
                field_map: BTreeMap::new(),
            })
            .unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));

        // Invalid CEL filter -> InvalidArgument.
        let err = store
            .upsert_binding(NewBinding {
                app_id: "app1".into(),
                app_collection: "recipes".into(),
                schema_version: 1,
                target_collection: "recipes".into(),
                filter: Some("title ==".into()),
                defaults: Map::new(),
                field_map: BTreeMap::new(),
            })
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)));

        // Unknown top-level field_map target -> InvalidArgument.
        let err = store
            .upsert_binding(NewBinding {
                app_id: "app1".into(),
                app_collection: "recipes".into(),
                schema_version: 1,
                target_collection: "recipes".into(),
                filter: None,
                defaults: Map::new(),
                field_map: BTreeMap::from([("label".into(), "not_a_field".into())]),
            })
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)));

        // Malformed ext target paths -> InvalidArgument.
        for bad_ext in ["ext", "ext.", "ext.app", "ext.app.", "ext..key", "ext.a-b.k"] {
            let err = store
                .upsert_binding(NewBinding {
                    app_id: "app1".into(),
                    app_collection: "recipes".into(),
                    schema_version: 1,
                    target_collection: "recipes".into(),
                    filter: None,
                    defaults: Map::new(),
                    field_map: BTreeMap::from([("extra".into(), bad_ext.into())]),
                })
                .unwrap_err();
            assert!(
                matches!(err, Error::InvalidArgument(_)),
                "bad ext target {bad_ext} should be rejected"
            );
        }

        // Valid binding + upsert preserves id and updates fields.
        let b1 = store
            .upsert_binding(NewBinding {
                app_id: "app1".into(),
                app_collection: "recipes".into(),
                schema_version: 1,
                target_collection: "recipes".into(),
                filter: Some(r#"servings > 1"#.into()),
                defaults: Map::new(),
                field_map: BTreeMap::from([
                    ("name".into(), "title".into()),
                    ("rating".into(), "ext.app1.rating".into()),
                ]),
            })
            .unwrap();
        let b2 = store
            .upsert_binding(NewBinding {
                app_id: "app1".into(),
                app_collection: "recipes".into(),
                schema_version: 1,
                target_collection: "recipes".into(),
                filter: Some(r#"servings > 2"#.into()),
                defaults: Map::new(),
                field_map: BTreeMap::from([("name".into(), "title".into())]),
            })
            .unwrap();
        assert_eq!(b1.id, b2.id);
        assert_eq!(b2.filter.as_deref(), Some("servings > 2"));
        assert_eq!(store.bindings(Some("app1"), None).unwrap().len(), 1);
        assert_eq!(store.bindings(None, Some("recipes")).unwrap().len(), 1);

        store.delete_binding(&b1.id).unwrap();
        assert!(store.bindings(Some("app1"), None).unwrap().is_empty());
        assert!(matches!(
            store.delete_binding(&b1.id),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn uninstall_cleans_bindings_and_schemas_without_destroying_household_records() {
        let store = Store::open_in_memory().unwrap();
        let files = app_bundle(
            "recipe-book",
            "1.0.0",
            serde_json::to_value(vec![recipes_schema()]).unwrap(),
            json!(["recipes:write"]),
        );
        store.install_app(&files, "people/alex").unwrap();
        assert_eq!(store.bindings(Some("recipe-book"), None).unwrap().len(), 1);
        assert!(store.app_schema("recipe-book", Some(1)).unwrap().is_some());

        store
            .create(
                "recipes",
                Some("pancakes"),
                json!({
                    "title": "Pancakes",
                    "servings": 4,
                    "ext": {
                        "recipe_book": {"favorite": true},
                        "other_app": {"keep": "yes"}
                    }
                }),
                "apps/recipe-book",
            )
            .unwrap();

        let stripped = store
            .uninstall_app("recipe-book", true, "people/alex")
            .unwrap();
        assert_eq!(stripped, 1);

        // Bindings and app_schemas removed.
        assert!(store
            .bindings(Some("recipe-book"), None)
            .unwrap()
            .is_empty());
        assert!(store.app_schema("recipe-book", None).unwrap().is_none());

        // Household collection and record are preserved; only ext.recipe_book stripped.
        assert!(store.collection("recipes").is_ok());
        let rec = store.get("recipes", "pancakes").unwrap();
        assert_eq!(rec.data["title"], "Pancakes");
        assert!(rec.data["ext"].get("recipe_book").is_none());
        assert_eq!(rec.data["ext"]["other_app"]["keep"], "yes");
    }

    #[test]
    fn bindings_and_app_schemas_round_trip_through_encrypted_backup() {
        let src = Store::open_in_memory().unwrap();
        let recovery = src.create_recovery_key().unwrap();

        let files = app_bundle(
            "recipe-book",
            "1.0.0",
            serde_json::to_value(vec![recipes_schema()]).unwrap(),
            json!(["recipes:write"]),
        );
        src.install_app(&files, "people/alex").unwrap();
        let custom_binding = src
            .upsert_binding(NewBinding {
                app_id: "recipe-book".into(),
                app_collection: "recipes".into(),
                schema_version: 2,
                target_collection: "recipes".into(),
                filter: Some(r#"servings >= 2"#.into()),
                defaults: Map::from_iter([("servings".into(), json!(4))]),
                field_map: BTreeMap::from([
                    ("name".into(), "title".into()),
                    ("stars".into(), "ext.recipe_book.stars".into()),
                ]),
            })
            .unwrap();

        let mut buf = Vec::new();
        src.write_backup(&mut buf).unwrap();

        let dst = Store::open_in_memory().unwrap();
        dst.restore_backup(&mut &buf[..], &recovery).unwrap();

        let restored_schema = dst.app_schema("recipe-book", Some(1)).unwrap().unwrap();
        assert_eq!(restored_schema.collections, vec![recipes_schema()]);

        let restored_v1 = dst
            .resolve_binding("recipe-book", "recipes", Some(1))
            .unwrap()
            .unwrap();
        assert_eq!(restored_v1.target_collection, "recipes");

        let restored_v2 = dst
            .resolve_binding("recipe-book", "recipes", Some(2))
            .unwrap()
            .unwrap();
        assert_eq!(restored_v2, custom_binding);
    }

    // -----------------------------------------------------------------------
    // Task 03 pure binding translation unit tests
    // -----------------------------------------------------------------------

    fn tasks_schema() -> Collection {
        Collection {
            name: "tasks".into(),
            type_name: "task".into(),
            id_prefix: "tk".into(),
            description: "Household tasks".into(),
            fields: vec![
                Field {
                    name: "title".into(),
                    kind: Kind::String,
                    required: true,
                    description: String::new(),
                },
                Field {
                    name: "done".into(),
                    kind: Kind::Bool,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "list".into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "due_time".into(),
                    kind: Kind::Timestamp,
                    required: false,
                    description: String::new(),
                },
            ],
        }
    }

    fn chores_schema() -> Collection {
        Collection {
            name: "chores".into(),
            type_name: "chore".into(),
            id_prefix: "ch".into(),
            description: "Household chores".into(),
            fields: vec![
                Field {
                    name: "label".into(),
                    kind: Kind::String,
                    required: true,
                    description: String::new(),
                },
                Field {
                    name: "completed".into(),
                    kind: Kind::Bool,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "points".into(),
                    kind: Kind::Number,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "notes".into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "due_time".into(),
                    kind: Kind::Timestamp,
                    required: false,
                    description: String::new(),
                },
            ],
        }
    }

    fn chores_binding() -> Binding {
        Binding {
            id: "bd12345678".into(),
            path: "bindings/bd12345678".into(),
            app_id: "app-b".into(),
            app_collection: "chores".into(),
            schema_version: 1,
            target_collection: "tasks".into(),
            filter: Some(r#"list == "Chores""#.into()),
            defaults: Map::from_iter([("list".into(), json!("Chores"))]),
            field_map: BTreeMap::from([
                ("label".into(), "title".into()),
                ("completed".into(), "done".into()),
                ("points".into(), "ext.app_b.points".into()),
            ]),
            create_time: "2026-01-01T00:00:00Z".into(),
            update_time: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn translate_write_body_create_defaults_and_ext_spillover() {
        let binding = chores_binding();
        let target = tasks_schema();

        let translated = translate_write_body(
            &binding,
            "app-b",
            json!({
                "label": "Mow lawn",
                "completed": false,
                "points": 10,
                "notes": "Use electric mower",
                "due_time": "2026-06-01T12:00:00Z",
                "ext": { "app_b": { "color": "green" } }
            }),
            true,
            Some(&target),
        )
        .unwrap();

        assert_eq!(
            translated,
            json!({
                "title": "Mow lawn",
                "done": false,
                "list": "Chores",
                "due_time": "2026-06-01T12:00:00Z",
                "ext": {
                    "app_b": {
                        "color": "green",
                        "points": 10,
                        "notes": "Use electric mower"
                    }
                }
            })
        );

        // Explicit app-supplied value must NOT be overwritten by binding.defaults.
        let explicit = translate_write_body(
            &binding,
            "app-b",
            json!({"label": "Mow", "list": "Yard"}),
            true,
            Some(&target),
        )
        .unwrap();
        assert_eq!(explicit["list"], "Yard");
    }

    #[test]
    fn translate_write_body_patch_preserves_nulls_and_skips_defaults() {
        let binding = chores_binding();
        let target = tasks_schema();

        let patch = translate_write_body(
            &binding,
            "app-b",
            json!({
                "completed": true,
                "due_time": null,
                "points": null,
                "notes": null
            }),
            false,
            Some(&target),
        )
        .unwrap();

        // Defaults must NOT be applied on PATCH.
        assert!(patch.get("list").is_none());
        assert_eq!(patch["done"], json!(true));
        // Top-level null preserved for RFC 7396 deletion.
        assert_eq!(patch.get("due_time"), Some(&Value::Null));
        // Mapped and spilled ext nulls preserved for RFC 7396 deletion.
        assert_eq!(patch["ext"]["app_b"].get("points"), Some(&Value::Null));
        assert_eq!(patch["ext"]["app_b"].get("notes"), Some(&Value::Null));
    }

    #[test]
    fn project_record_inverts_field_map_lifts_spilled_ext_and_keeps_envelope() {
        let binding = chores_binding();
        let app_coll = chores_schema();
        let raw = store::Resource {
            collection: "tasks".into(),
            id: "tk42".into(),
            owner: "household".into(),
            data: serde_json::from_value(json!({
                "title": "Mow lawn",
                "done": true,
                "list": "Chores",
                "due_time": "2026-06-01T12:00:00Z",
                "ext": {
                    "app_b": {
                        "points": 10,
                        "notes": "Front and back",
                        "extra_raw": "kept_in_ext"
                    },
                    "other_app": { "tag": "weekend" }
                }
            }))
            .unwrap(),
            revision: 3,
            create_time: "2026-05-01T00:00:00Z".into(),
            update_time: "2026-05-02T00:00:00Z".into(),
            delete_time: None,
        };

        let projected = project_record(&binding, "app-b", raw, Some(&app_coll));
        assert_eq!(projected.collection, "chores");
        assert_eq!(projected.path(), "chores/tk42");
        assert_eq!(projected.id, "tk42");
        assert_eq!(projected.owner, "household");
        assert_eq!(projected.etag(), "\"r3\"");
        assert_eq!(projected.create_time, "2026-05-01T00:00:00Z");
        assert_eq!(projected.update_time, "2026-05-02T00:00:00Z");
        assert_eq!(projected.data["label"], "Mow lawn");
        assert_eq!(projected.data["completed"], true);
        assert_eq!(projected.data["points"], 10);
        assert_eq!(projected.data["notes"], "Front and back");
        assert_eq!(projected.data["due_time"], "2026-06-01T12:00:00Z");
        // Target-only fields and renamed source keys are omitted.
        assert!(projected.data.get("title").is_none());
        assert!(projected.data.get("done").is_none());
        assert!(projected.data.get("list").is_none());
        // Undeclared explicit ext keys remain intact under `ext`.
        assert_eq!(projected.data["ext"]["app_b"]["extra_raw"], "kept_in_ext");
        assert!(projected.data["ext"]["app_b"].get("points").is_none());
        assert!(projected.data["ext"]["app_b"].get("notes").is_none());
        assert_eq!(projected.data["ext"]["other_app"]["tag"], "weekend");
    }

    #[test]
    fn project_record_omits_empty_ext_when_all_keys_lifted() {
        let binding = chores_binding();
        let app_coll = chores_schema();
        let raw = store::Resource {
            collection: "tasks".into(),
            id: "tk9".into(),
            owner: "household".into(),
            data: serde_json::from_value(json!({
                "title": "Sweep porch",
                "done": false,
                "list": "Chores",
                "ext": { "app_b": { "points": 5 } }
            }))
            .unwrap(),
            revision: 1,
            create_time: "2026-05-01T00:00:00Z".into(),
            update_time: "2026-05-01T00:00:00Z".into(),
            delete_time: None,
        };
        let projected = project_record(&binding, "app-b", raw, Some(&app_coll));
        assert_eq!(projected.data["label"], "Sweep porch");
        assert_eq!(projected.data["completed"], false);
        assert_eq!(projected.data["points"], 5);
        assert!(projected.data.get("ext").is_none());
    }

    #[test]
    fn translate_filter_rewrites_fields_spills_unmapped_and_protects_literals() {
        let binding = chores_binding();
        let target = tasks_schema();

        let combined = translate_filter(
            &binding,
            "app-b",
            Some(r#"completed == false && points > 5 && notes == "completed && label" && id != null"#),
            Some(&target),
        )
        .unwrap()
        .unwrap();

        assert!(combined.starts_with(r#"(list == "Chores") && ("#));
        assert!(combined.contains("done == false"));
        assert!(combined.contains("ext.app_b.points > 5"));
        assert!(combined.contains(r#"ext.app_b.notes == "completed && label""#));
        assert!(combined.contains("id != null"));
        validate_filter(&combined).unwrap();

        // No app filter -> returns binding.filter directly.
        assert_eq!(
            translate_filter(&binding, "app-b", None, Some(&target)).unwrap(),
            Some(r#"list == "Chores""#.into())
        );

        // Invalid CEL returns Err.
        assert!(translate_filter(&binding, "app-b", Some("completed = true"), Some(&target)).is_err());
    }

    #[test]
    fn translate_order_by_rewrites_mapped_spilled_and_preserves_direction_and_system() {
        let binding = chores_binding();
        let target = tasks_schema();

        assert_eq!(
            translate_order_by(
                &binding,
                "app-b",
                Some("-completed, label, -points, notes, -create_time, id"),
                Some(&target),
            ),
            Some("-done, title, -ext.app_b.points, ext.app_b.notes, -create_time, id".into())
        );
        assert_eq!(translate_order_by(&binding, "app-b", None, Some(&target)), None);
        assert_eq!(
            translate_order_by(&binding, "app-b", Some("   "), Some(&target)),
            None
        );
    }

    #[test]
    fn record_matches_binding_scopes_in_memory() {
        let binding = chores_binding();
        let make = |list: Option<&str>| store::Resource {
            collection: "tasks".into(),
            id: "tk1".into(),
            owner: "household".into(),
            data: match list {
                Some(l) => serde_json::from_value(json!({"title": "X", "list": l})).unwrap(),
                None => serde_json::from_value(json!({"title": "X"})).unwrap(),
            },
            revision: 1,
            create_time: "2026-01-01T00:00:00Z".into(),
            update_time: "2026-01-01T00:00:00Z".into(),
            delete_time: None,
        };

        assert!(record_matches_binding(&binding, &make(Some("Chores"))).unwrap());
        assert!(!record_matches_binding(&binding, &make(Some("Groceries"))).unwrap());
        assert!(!record_matches_binding(&binding, &make(None)).unwrap());

        let mut unfiltered = binding.clone();
        unfiltered.filter = None;
        assert!(record_matches_binding(&unfiltered, &make(Some("Groceries"))).unwrap());
        assert!(record_matches_binding(&unfiltered, &make(None)).unwrap());
    }

    #[test]
    fn suggest_overlaps_exact_name_match() {
        let store = Store::open_in_memory().unwrap();
        let existing = Collection {
            name: "recipes".into(),
            type_name: "recipe".into(),
            id_prefix: "rp".into(),
            description: "Family recipes".into(),
            fields: vec![
                Field {
                    name: "title".into(),
                    kind: Kind::String,
                    required: true,
                    description: "Recipe title".into(),
                },
                Field {
                    name: "instructions".into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "servings".into(),
                    kind: Kind::Number,
                    required: false,
                    description: String::new(),
                },
            ],
        };
        store.register_collection(&existing, "people/alex").unwrap();

        let declared = vec![Collection {
            name: "recipes".into(),
            type_name: "recipe".into(),
            id_prefix: "rc".into(),
            description: "My cookbook".into(),
            fields: vec![
                Field {
                    name: "title".into(),
                    kind: Kind::String,
                    required: true,
                    description: String::new(),
                },
                Field {
                    name: "instructions".into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "rating".into(),
                    kind: Kind::Number,
                    required: false,
                    description: String::new(),
                },
            ],
        }];

        let suggestions = suggest_overlaps(&store, "chef-app-a1b2c3", &declared).unwrap();
        assert_eq!(suggestions.len(), 1, "{suggestions:?}");
        let s = &suggestions[0];
        assert_eq!(s.app_collection, "recipes");
        assert_eq!(s.target_collection, "recipes");
        assert!(s.score >= 0.75, "score={}", s.score);
        assert_eq!(s.field_map.get("title").map(String::as_str), Some("title"));
        assert_eq!(
            s.field_map.get("instructions").map(String::as_str),
            Some("instructions")
        );
        assert_eq!(
            s.field_map.get("rating").map(String::as_str),
            Some("ext.chef_app_a1b2c3.rating")
        );
        assert!(s.summary.contains("recipes"), "{}", s.summary);
        assert!(s.summary.contains("rating"), "{}", s.summary);
    }

    #[test]
    fn suggest_overlaps_synonym_collection_and_fields() {
        let store = Store::open_in_memory().unwrap();
        let tasks = Collection {
            name: "tasks".into(),
            type_name: "task".into(),
            id_prefix: "tk".into(),
            description: "Household tasks".into(),
            fields: vec![
                Field {
                    name: "title".into(),
                    kind: Kind::String,
                    required: true,
                    description: String::new(),
                },
                Field {
                    name: "done".into(),
                    kind: Kind::Bool,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "due_time".into(),
                    kind: Kind::Timestamp,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "list".into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
                },
            ],
        };
        store.register_collection(&tasks, "people/alex").unwrap();

        let chores = vec![Collection {
            name: "chores".into(),
            type_name: "chore".into(),
            id_prefix: "ch".into(),
            description: "Family chores".into(),
            fields: vec![
                Field {
                    name: "label".into(),
                    kind: Kind::String,
                    required: true,
                    description: String::new(),
                },
                Field {
                    name: "completed".into(),
                    kind: Kind::Bool,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "due_date".into(),
                    kind: Kind::Timestamp,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "points".into(),
                    kind: Kind::Number,
                    required: false,
                    description: String::new(),
                },
            ],
        }];

        let suggestions = suggest_overlaps(&store, "chore-buddy", &chores).unwrap();
        assert_eq!(suggestions.len(), 1, "{suggestions:?}");
        let s = &suggestions[0];
        assert_eq!(s.app_collection, "chores");
        assert_eq!(s.target_collection, "tasks");
        assert_eq!(s.field_map.get("label").map(String::as_str), Some("title"));
        assert_eq!(
            s.field_map.get("completed").map(String::as_str),
            Some("done")
        );
        assert_eq!(
            s.field_map.get("due_date").map(String::as_str),
            Some("due_time")
        );
        assert_eq!(
            s.field_map.get("points").map(String::as_str),
            Some("ext.chore_buddy.points")
        );
        assert!(!s.field_map["points"].contains('-'));
        assert!(s.summary.contains("tasks"), "{}", s.summary);
    }

    #[test]
    fn suggest_overlaps_non_overlapping_domain_returns_empty() {
        let store = Store::open_in_memory().unwrap();
        let receipts = Collection {
            name: "receipts".into(),
            type_name: "receipt".into(),
            id_prefix: "rc".into(),
            description: "Store receipts".into(),
            fields: vec![
                Field {
                    name: "merchant".into(),
                    kind: Kind::String,
                    required: true,
                    description: String::new(),
                },
                Field {
                    name: "total".into(),
                    kind: Kind::Money,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "purchase_time".into(),
                    kind: Kind::Timestamp,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "notes".into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
                },
            ],
        };
        let tasks = tasks_schema();
        store.register_collection(&receipts, "people/alex").unwrap();
        store.register_collection(&tasks, "people/alex").unwrap();

        let declared = vec![
            Collection {
                name: "plant_waterings".into(),
                type_name: "plant_watering".into(),
                id_prefix: "pw".into(),
                description: "Houseplant watering log".into(),
                fields: vec![
                    Field {
                        name: "plant_name".into(),
                        kind: Kind::String,
                        required: true,
                        description: String::new(),
                    },
                    Field {
                        name: "watered_time".into(),
                        kind: Kind::Timestamp,
                        required: false,
                        description: String::new(),
                    },
                    Field {
                        name: "amount_ml".into(),
                        kind: Kind::Number,
                        required: false,
                        description: String::new(),
                    },
                ],
            },
            Collection {
                name: "garden_beds".into(),
                type_name: "garden_bed".into(),
                id_prefix: "gb".into(),
                description: "Backyard garden beds".into(),
                fields: vec![
                    Field {
                        name: "name".into(),
                        kind: Kind::String,
                        required: true,
                        description: String::new(),
                    },
                    Field {
                        name: "notes".into(),
                        kind: Kind::String,
                        required: false,
                        description: String::new(),
                    },
                ],
            },
        ];

        let suggestions = suggest_overlaps(&store, "plant-pal", &declared).unwrap();
        assert!(
            suggestions.is_empty(),
            "unrelated domains must not trigger overlap suggestions: {suggestions:?}"
        );
    }

    #[test]
    fn suggest_overlaps_skips_people_collection() {
        let store = Store::open_in_memory().unwrap();
        let members = vec![Collection {
            name: "members".into(),
            type_name: "person".into(),
            id_prefix: "mb".into(),
            description: "Family people".into(),
            fields: vec![
                Field {
                    name: "display_name".into(),
                    kind: Kind::String,
                    required: true,
                    description: String::new(),
                },
                Field {
                    name: "email".into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
                },
                Field {
                    name: "phone".into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
                },
            ],
        }];

        let suggestions = suggest_overlaps(&store, "club-roster", &members).unwrap();
        assert!(
            suggestions.is_empty(),
            "people collection must always be skipped: {suggestions:?}"
        );
    }
}

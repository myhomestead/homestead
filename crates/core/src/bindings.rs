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
    /// Creates a distinct household collection named `target_name` and binds
    /// `(app_id, name)` to it.
    CreateSeparate { target_name: String },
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

/// Produces a valid, collision-free collection name (`[a-z][a-z0-9_]*`, max 48
/// chars, not reserved, not in `taken`) by prefixing `coll_name` with a
/// sanitized version of `app_id`.
pub(crate) fn sanitized_prefixed_name(
    app_id: &str,
    coll_name: &str,
    taken: &HashSet<String>,
) -> String {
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
                schema::validate_collection_name(target_name)?;
                if !taken_names.insert(target_name.clone()) {
                    return Err(Error::AlreadyExists(format!(
                        "collection \"{target_name}\" already exists"
                    )));
                }
                actions[idx] = Some(PlannedAction::Create {
                    spec: spec.clone(),
                    target_name: target_name.clone(),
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
}

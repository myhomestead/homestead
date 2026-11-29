//! Lazy bidirectional schema lenses and additive-only JS transforms.
//!
//! Instead of eagerly rewriting every record on disk when a household
//! collection evolves, each `records` row carries its `schema_version` and
//! `collection_lenses` stores the chain of evolution steps between versions:
//!
//! - **Declarative lenses** (`kind = "declarative"`): bidirectional `forward`
//!   and `backward` transforms (`rename_field`, `set_default`, `map_enum`,
//!   `wrap_array`, `convert_money`, `move_to_ext`, `promote_from_ext`) plus
//!   SQLite `CASE`-based CEL `filter` / `order_by` query rewriting.
//! - **Additive-only JS transforms** (`kind = "js_additive"`): pure stateless
//!   JavaScript `compute(record)` functions that may only populate *new* fields
//!   (`target_fields`), never overwriting or deleting existing source fields.
//!   They run lazily on read (`backfill: false`) or via an opt-in lightweight
//!   patch backfill (`backfill: true`) when an app needs to filter/sort on the
//!   computed field.

use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::filter::{self, FieldMap};
use crate::schema::{self, Collection};
use crate::{ids, timefmt, Error, Result, Store};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS collection_lenses (
    id              TEXT PRIMARY KEY,
    collection      TEXT NOT NULL,
    from_version    INTEGER NOT NULL,
    to_version      INTEGER NOT NULL,
    proposal_id     TEXT,
    kind            TEXT NOT NULL,
    spec_json       TEXT NOT NULL,
    create_time     TEXT NOT NULL,
    UNIQUE (collection, from_version, to_version, id)
);
CREATE INDEX IF NOT EXISTS collection_lenses_by_coll
    ON collection_lenses (collection, from_version, to_version);

CREATE TABLE IF NOT EXISTS proposal_collections (
    proposal_id     TEXT NOT NULL,
    collection      TEXT NOT NULL,
    from_version    INTEGER NOT NULL,
    to_version      INTEGER NOT NULL,
    PRIMARY KEY (proposal_id, collection)
);
CREATE INDEX IF NOT EXISTS proposal_collections_by_coll
    ON proposal_collections (collection, to_version DESC);
"#;

/// Callback invoked by `homestead-core` when evaluating a `js_additive` step.
/// Provided by `homestead-hub`'s pure QuickJS evaluator (`runtime::eval_pure_compute`).
pub type JsComputeFn<'a> =
    &'a dyn Fn(&str, &[String], &Map<String, Value>) -> Result<Map<String, Value>>;

/// One declarative bidirectional field transform inside a `LensStep::Declarative`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum LensOp {
    /// Renames a top-level field `from` ⇄ `to`.
    RenameField { from: String, to: String },
    /// Supplies a default value when `field` is missing or null on forward read.
    SetDefault { field: String, value: Value },
    /// Maps enum string values `forward` (v1 → v2) and `backward` (v2 → v1).
    MapEnum {
        field: String,
        #[serde(default)]
        forward: BTreeMap<String, String>,
        #[serde(default)]
        backward: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_forward: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_backward: Option<String>,
    },
    /// Wraps a scalar value `v` ⇄ `[v]` (backward unwraps the first element).
    WrapArray { field: String },
    /// Converts a numeric amount `n` ⇄ `{"amount": n, "currency_code": default_currency}`.
    ConvertMoney {
        field: String,
        default_currency: String,
    },
    /// Moves a top-level field `field` ⇄ `ext.<namespace>.<ext_key>`.
    MoveToExt {
        field: String,
        namespace: String,
        ext_key: String,
    },
    /// Promotes `ext.<namespace>.<ext_key>` ⇄ top-level `field`.
    PromoteFromExt {
        namespace: String,
        ext_key: String,
        field: String,
    },
}

/// One schema evolution lens step attached to an `AlterCollection` proposal op.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LensStep {
    Declarative {
        ops: Vec<LensOp>,
    },
    JsAdditive {
        target_fields: Vec<String>,
        script: String,
        #[serde(default)]
        backfill: bool,
    },
}

/// A persisted lens row from `collection_lenses`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoredLens {
    pub id: String,
    pub collection: String,
    pub from_version: u32,
    pub to_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal_id: Option<String>,
    pub step: LensStep,
    pub create_time: String,
}

/// One entry in a collection's schema evolution history (backed by applied proposals).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CollectionHistoryEntry {
    pub proposal_id: String,
    pub proposal_path: String,
    pub title: String,
    pub summary: String,
    pub proposer: String,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decide_time: Option<String>,
    pub collection: String,
    pub from_version: u32,
    pub to_version: u32,
    pub lenses: Vec<StoredLens>,
}

fn validate_field_ident(name: &str, label: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > schema::MAX_IDENT_LEN
        || !name.starts_with(|c: char| c.is_ascii_lowercase())
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(Error::invalid(format!(
            "{label} \"{name}\" must be lowercase snake_case"
        )));
    }
    if schema::RESERVED_FIELD_NAMES.contains(&name) {
        return Err(Error::invalid(format!(
            "{label} \"{name}\" is a reserved field name"
        )));
    }
    Ok(())
}

/// Validates lens steps against `(old_spec, new_spec)`.
///
/// Crucially enforces the **additive-only invariant** for `JsAdditive`:
/// every field in `target_fields` must exist on `new_spec` and must NOT have
/// existed on `old_spec` so JS transforms can never overwrite or destroy
/// existing source fields.
pub fn validate_lens_steps(
    steps: &[LensStep],
    old_spec: Option<&Collection>,
    new_spec: &Collection,
) -> Result<()> {
    let old_fields: HashSet<&str> = old_spec
        .map(|c| c.fields.iter().map(|f| f.name.as_str()).collect())
        .unwrap_or_default();
    let new_fields: HashSet<&str> = new_spec.fields.iter().map(|f| f.name.as_str()).collect();

    for step in steps {
        match step {
            LensStep::Declarative { ops } => {
                if ops.is_empty() {
                    return Err(Error::invalid(
                        "declarative lens step must include at least one op",
                    ));
                }
                for op in ops {
                    match op {
                        LensOp::RenameField { from, to } => {
                            validate_field_ident(from, "rename_field.from")?;
                            validate_field_ident(to, "rename_field.to")?;
                            if from == to {
                                return Err(Error::invalid(
                                    "rename_field.from and rename_field.to must differ",
                                ));
                            }
                        }
                        LensOp::SetDefault { field, .. } => {
                            validate_field_ident(field, "set_default.field")?;
                        }
                        LensOp::MapEnum {
                            field,
                            forward,
                            backward,
                            ..
                        } => {
                            validate_field_ident(field, "map_enum.field")?;
                            if forward.is_empty() && backward.is_empty() {
                                return Err(Error::invalid(
                                    "map_enum must define at least one mapping entry",
                                ));
                            }
                        }
                        LensOp::WrapArray { field } => {
                            validate_field_ident(field, "wrap_array.field")?;
                        }
                        LensOp::ConvertMoney {
                            field,
                            default_currency,
                        } => {
                            validate_field_ident(field, "convert_money.field")?;
                            if default_currency.len() != 3
                                || !default_currency.bytes().all(|b| b.is_ascii_uppercase())
                            {
                                return Err(Error::invalid(format!(
                                    "convert_money.default_currency \"{default_currency}\" must be a 3-letter uppercase ISO code"
                                )));
                            }
                        }
                        LensOp::MoveToExt {
                            field,
                            namespace,
                            ext_key,
                        } => {
                            validate_field_ident(field, "move_to_ext.field")?;
                            validate_field_ident(namespace, "move_to_ext.namespace")?;
                            validate_field_ident(ext_key, "move_to_ext.ext_key")?;
                        }
                        LensOp::PromoteFromExt {
                            namespace,
                            ext_key,
                            field,
                        } => {
                            validate_field_ident(namespace, "promote_from_ext.namespace")?;
                            validate_field_ident(ext_key, "promote_from_ext.ext_key")?;
                            validate_field_ident(field, "promote_from_ext.field")?;
                        }
                    }
                }
            }
            LensStep::JsAdditive {
                target_fields,
                script,
                ..
            } => {
                if target_fields.is_empty() {
                    return Err(Error::invalid(
                        "js_additive lens step must declare at least one target_field",
                    ));
                }
                if script.trim().is_empty() {
                    return Err(Error::invalid("js_additive lens step needs a non-empty script"));
                }
                if script.len() > 64 * 1024 {
                    return Err(Error::invalid(
                        "js_additive script exceeds 64 KiB limit",
                    ));
                }
                let mut seen = HashSet::new();
                for tf in target_fields {
                    validate_field_ident(tf, "js_additive.target_fields")?;
                    if !seen.insert(tf.as_str()) {
                        return Err(Error::invalid(format!(
                            "duplicate target_field \"{tf}\" in js_additive lens"
                        )));
                    }
                    if !new_fields.contains(tf.as_str()) {
                        return Err(Error::invalid(format!(
                            "js_additive target_field \"{tf}\" is not declared on the target collection schema"
                        )));
                    }
                    if old_fields.contains(tf.as_str()) {
                        return Err(Error::invalid(format!(
                            "js_additive target_field \"{tf}\" already existed on the prior schema; JS transforms must be additive-only and cannot overwrite existing fields"
                        )));
                    }
                }
            }
        }
    }
    Ok(())
}

fn read_ext(data: &Map<String, Value>, namespace: &str, key: &str) -> Option<Value> {
    data.get("ext")
        .and_then(Value::as_object)
        .and_then(|ext| ext.get(namespace))
        .and_then(Value::as_object)
        .and_then(|ns| ns.get(key))
        .cloned()
}

fn write_ext(data: &mut Map<String, Value>, namespace: &str, key: &str, value: Value) {
    let ext = data
        .entry("ext".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !ext.is_object() {
        *ext = Value::Object(Map::new());
    }
    let ext_obj = ext.as_object_mut().unwrap();
    let ns = ext_obj
        .entry(namespace.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !ns.is_object() {
        *ns = Value::Object(Map::new());
    }
    ns.as_object_mut().unwrap().insert(key.to_string(), value);
}

fn remove_ext(data: &mut Map<String, Value>, namespace: &str, key: &str) -> Option<Value> {
    let val = data
        .get_mut("ext")
        .and_then(Value::as_object_mut)
        .and_then(|ext| ext.get_mut(namespace))
        .and_then(Value::as_object_mut)
        .and_then(|ns| ns.remove(key));
    // Prune empty namespace / ext objects cleanly.
    if let Some(ext) = data.get_mut("ext").and_then(Value::as_object_mut) {
        if ext
            .get(namespace)
            .and_then(Value::as_object)
            .is_some_and(Map::is_empty)
        {
            ext.remove(namespace);
        }
        if ext.is_empty() {
            data.remove("ext");
        }
    }
    val
}

/// Applies one declarative `LensOp` in the forward (`from_version -> to_version`) direction.
pub fn apply_op_forward(op: &LensOp, data: &mut Map<String, Value>) {
    match op {
        LensOp::RenameField { from, to } => {
            if !data.contains_key(to) {
                if let Some(v) = data.remove(from) {
                    data.insert(to.clone(), v);
                }
            }
        }
        LensOp::SetDefault { field, value } => {
            let missing = match data.get(field) {
                None | Some(Value::Null) => true,
                Some(_) => false,
            };
            if missing {
                data.insert(field.clone(), value.clone());
            }
        }
        LensOp::MapEnum {
            field,
            forward,
            default_forward,
            ..
        } => {
            if let Some(Value::String(s)) = data.get(field).cloned() {
                if let Some(mapped) = forward.get(&s) {
                    data.insert(field.clone(), Value::String(mapped.clone()));
                } else if let Some(def) = default_forward {
                    data.insert(field.clone(), Value::String(def.clone()));
                }
            }
        }
        LensOp::WrapArray { field } => {
            if let Some(v) = data.get(field).cloned() {
                if !v.is_null() && !v.is_array() {
                    data.insert(field.clone(), Value::Array(vec![v]));
                }
            }
        }
        LensOp::ConvertMoney {
            field,
            default_currency,
        } => {
            if let Some(Value::Number(n)) = data.get(field).cloned() {
                let mut m = Map::new();
                m.insert("amount".into(), Value::Number(n));
                m.insert("currency_code".into(), Value::String(default_currency.clone()));
                data.insert(field.clone(), Value::Object(m));
            }
        }
        LensOp::MoveToExt {
            field,
            namespace,
            ext_key,
        } => {
            if let Some(v) = data.remove(field) {
                if !v.is_null() {
                    write_ext(data, namespace, ext_key, v);
                }
            }
        }
        LensOp::PromoteFromExt {
            namespace,
            ext_key,
            field,
        } => {
            if !data.contains_key(field) {
                if let Some(v) = remove_ext(data, namespace, ext_key) {
                    data.insert(field.clone(), v);
                }
            }
        }
    }
}

/// Applies one declarative `LensOp` in the backward (`to_version -> from_version`) direction.
pub fn apply_op_backward(op: &LensOp, data: &mut Map<String, Value>) {
    match op {
        LensOp::RenameField { from, to } => {
            if !data.contains_key(from) {
                if let Some(v) = data.remove(to) {
                    data.insert(from.clone(), v);
                }
            }
        }
        LensOp::SetDefault { field, value } => {
            if data.get(field) == Some(value) {
                data.remove(field);
            }
        }
        LensOp::MapEnum {
            field,
            forward,
            backward,
            default_backward,
            ..
        } => {
            if let Some(Value::String(s)) = data.get(field).cloned() {
                if let Some(mapped) = backward.get(&s) {
                    data.insert(field.clone(), Value::String(mapped.clone()));
                } else if let Some((orig, _)) = forward.iter().find(|(_, v)| v.as_str() == s.as_str())
                {
                    data.insert(field.clone(), Value::String(orig.clone()));
                } else if let Some(def) = default_backward {
                    data.insert(field.clone(), Value::String(def.clone()));
                }
            }
        }
        LensOp::WrapArray { field } => {
            if let Some(Value::Array(arr)) = data.get(field).cloned() {
                match arr.into_iter().next() {
                    Some(first) => {
                        data.insert(field.clone(), first);
                    }
                    None => {
                        data.remove(field);
                    }
                }
            }
        }
        LensOp::ConvertMoney { field, .. } => {
            if let Some(Value::Object(obj)) = data.get(field).cloned() {
                if let Some(amount) = obj.get("amount").cloned() {
                    data.insert(field.clone(), amount);
                }
            }
        }
        LensOp::MoveToExt {
            field,
            namespace,
            ext_key,
        } => {
            if !data.contains_key(field) {
                if let Some(v) = remove_ext(data, namespace, ext_key) {
                    data.insert(field.clone(), v);
                }
            }
        }
        LensOp::PromoteFromExt {
            namespace,
            ext_key,
            field,
        } => {
            if let Some(v) = data.remove(field) {
                if !v.is_null() && read_ext(data, namespace, ext_key).is_none() {
                    write_ext(data, namespace, ext_key, v);
                }
            }
        }
    }
}

/// Projects `data` from `from_version` to `to_version` by walking `lenses`
/// step-by-step (forward when `from_version < to_version`, backward when
/// `from_version > to_version`).
///
/// For `JsAdditive` steps:
/// - Forward: invokes `js_eval` if provided and any `target_field` is missing
///   from `data`, inserting only keys in `target_fields`.
/// - Backward: removes `target_fields` from `data` (never touching source fields).
pub fn project_record_data(
    data: &mut Map<String, Value>,
    from_version: u32,
    to_version: u32,
    lenses: &[StoredLens],
    js_eval: Option<JsComputeFn<'_>>,
) -> Result<()> {
    if from_version == to_version || lenses.is_empty() {
        return Ok(());
    }

    if from_version < to_version {
        let mut cur = from_version;
        while cur < to_version {
            let next = cur + 1;
            for lens in lenses
                .iter()
                .filter(|l| l.from_version == cur && l.to_version == next)
            {
                match &lens.step {
                    LensStep::Declarative { ops } => {
                        for op in ops {
                            apply_op_forward(op, data);
                        }
                    }
                    LensStep::JsAdditive {
                        target_fields,
                        script,
                        ..
                    } => {
                        let needs_compute = target_fields.iter().any(|f| !data.contains_key(f));
                        if needs_compute {
                            if let Some(eval) = js_eval {
                                let computed = eval(script, target_fields, data)?;
                                for tf in target_fields {
                                    if !data.contains_key(tf) {
                                        if let Some(v) = computed.get(tf) {
                                            data.insert(tf.clone(), v.clone());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            cur = next;
        }
    } else {
        let mut cur = from_version;
        while cur > to_version {
            let prev = cur - 1;
            let step_lenses: Vec<&StoredLens> = lenses
                .iter()
                .filter(|l| l.from_version == prev && l.to_version == cur)
                .collect();
            for lens in step_lenses.into_iter().rev() {
                match &lens.step {
                    LensStep::Declarative { ops } => {
                        for op in ops.iter().rev() {
                            apply_op_backward(op, data);
                        }
                    }
                    LensStep::JsAdditive { target_fields, .. } => {
                        for tf in target_fields {
                            data.remove(tf);
                        }
                    }
                }
            }
            cur = prev;
        }
    }
    Ok(())
}

fn sql_str_literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn sql_json_value_literal(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(sql_str_literal(s)),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(if *b { "1".into() } else { "0".into() }),
        Value::Null => Some("NULL".into()),
        _ => None,
    }
}

/// SQLite `FieldMap` that rewrites CEL `filter` / `order_by` field paths across
/// declarative lenses using `CASE WHEN schema_version < V THEN ... ELSE ... END`
/// so mixed-version rows on disk filter and sort identically.
pub struct LensColumns<'a> {
    pub current_version: u32,
    pub lenses: &'a [StoredLens],
}

impl<'a> LensColumns<'a> {
    /// Builds the SQL expression for a field path as seen at `target_ver`.
    fn expr_at_version(&self, path: &str, target_ver: u32) -> Result<String> {
        let segments = filter::check_path(path)?;
        let base_col = match path {
            "id" | "owner" | "created_by" | "create_time" | "update_time" | "delete_time" => {
                return Ok(path.to_string());
            }
            _ => format!("json_extract(data, '$.{}')", segments.join(".")),
        };
        if target_ver <= 1 || self.lenses.is_empty() {
            return Ok(base_col);
        }

        // Find any declarative lens stepping `(target_ver - 1) -> target_ver` that
        // affects the root segment of `path`.
        let root = segments[0];
        let rest = &segments[1..];
        let step_ops: Vec<&LensOp> = self
            .lenses
            .iter()
            .filter(|l| l.from_version == target_ver - 1 && l.to_version == target_ver)
            .flat_map(|l| match &l.step {
                LensStep::Declarative { ops } => ops.iter().collect::<Vec<_>>(),
                LensStep::JsAdditive { .. } => Vec::new(),
            })
            .collect();

        let prev_ver = target_ver - 1;
        for op in step_ops.iter().rev() {
            match op {
                LensOp::RenameField { from, to } if to == root => {
                    let old_path = if rest.is_empty() {
                        from.clone()
                    } else {
                        format!("{from}.{}", rest.join("."))
                    };
                    let old_expr = self.expr_at_version(&old_path, prev_ver)?;
                    return Ok(format!(
                        "(CASE WHEN schema_version < {target_ver} THEN {old_expr} ELSE {base_col} END)"
                    ));
                }
                LensOp::SetDefault { field, value } if field == root && rest.is_empty() => {
                    if let Some(lit) = sql_json_value_literal(value) {
                        let old_expr = self.expr_at_version(path, prev_ver)?;
                        return Ok(format!(
                            "(CASE WHEN schema_version < {target_ver} THEN COALESCE({old_expr}, {lit}) ELSE {base_col} END)"
                        ));
                    }
                }
                LensOp::MapEnum {
                    field,
                    forward,
                    default_forward,
                    ..
                } if field == root && rest.is_empty() => {
                    let old_expr = self.expr_at_version(path, prev_ver)?;
                    let mut whens = String::new();
                    for (k, v) in forward {
                        whens.push_str(&format!(
                            " WHEN {} THEN {}",
                            sql_str_literal(k),
                            sql_str_literal(v)
                        ));
                    }
                    let else_branch = match default_forward {
                        Some(d) => sql_str_literal(d),
                        None => old_expr.clone(),
                    };
                    return Ok(format!(
                        "(CASE WHEN schema_version < {target_ver} THEN (CASE {old_expr}{whens} ELSE {else_branch} END) ELSE {base_col} END)"
                    ));
                }
                LensOp::ConvertMoney {
                    field,
                    default_currency,
                } if field == root => {
                    if rest == ["amount"] {
                        let old_expr = self.expr_at_version(field, prev_ver)?;
                        return Ok(format!(
                            "(CASE WHEN schema_version < {target_ver} THEN {old_expr} ELSE {base_col} END)"
                        ));
                    } else if rest == ["currency_code"] {
                        let old_expr = self.expr_at_version(field, prev_ver)?;
                        let cur = sql_str_literal(default_currency);
                        return Ok(format!(
                            "(CASE WHEN schema_version < {target_ver} THEN (CASE WHEN {old_expr} IS NOT NULL THEN {cur} ELSE NULL END) ELSE {base_col} END)"
                        ));
                    }
                }
                LensOp::PromoteFromExt {
                    namespace,
                    ext_key,
                    field,
                } if field == root => {
                    let old_path = if rest.is_empty() {
                        format!("ext.{namespace}.{ext_key}")
                    } else {
                        format!("ext.{namespace}.{ext_key}.{}", rest.join("."))
                    };
                    let old_expr = self.expr_at_version(&old_path, prev_ver)?;
                    return Ok(format!(
                        "(CASE WHEN schema_version < {target_ver} THEN {old_expr} ELSE {base_col} END)"
                    ));
                }
                LensOp::MoveToExt {
                    field,
                    namespace,
                    ext_key,
                } if root == "ext"
                    && rest.len() >= 2
                    && rest[0] == namespace
                    && rest[1] == ext_key =>
                {
                    let old_path = if rest.len() == 2 {
                        field.clone()
                    } else {
                        format!("{field}.{}", rest[2..].join("."))
                    };
                    let old_expr = self.expr_at_version(&old_path, prev_ver)?;
                    return Ok(format!(
                        "(CASE WHEN schema_version < {target_ver} THEN {old_expr} ELSE {base_col} END)"
                    ));
                }
                _ => {}
            }
        }

        // Recurse so earlier-version lenses on the same path still apply.
        let prev_expr = self.expr_at_version(path, prev_ver)?;
        if prev_expr == base_col {
            Ok(base_col)
        } else {
            Ok(format!(
                "(CASE WHEN schema_version < {target_ver} THEN {prev_expr} ELSE {base_col} END)"
            ))
        }
    }
}

impl<'a> FieldMap for LensColumns<'a> {
    fn column(&self, path: &str) -> Result<String> {
        self.expr_at_version(path, self.current_version)
    }
}

/// Collects every field path referenced by a CEL filter expression.
pub fn collect_filter_fields(expr: &filter::Expr, out: &mut HashSet<String>) {
    match expr {
        filter::Expr::Or(a, b) | filter::Expr::And(a, b) => {
            collect_filter_fields(a, out);
            collect_filter_fields(b, out);
        }
        filter::Expr::Not(inner) => collect_filter_fields(inner, out),
        filter::Expr::Cmp { left, right, .. } => {
            if let filter::Term::Field(f) = left {
                out.insert(f.clone());
            }
            if let filter::Term::Field(f) = right {
                out.insert(f.clone());
            }
        }
    }
}

/// Checks whether a `filter` or `order_by` references an un-backfilled
/// `js_additive` field when older-version rows still exist on disk.
pub fn check_query_for_unbackfilled_js(
    filter_str: Option<&str>,
    order_by: Option<&str>,
    lenses: &[StoredLens],
    min_record_version: Option<u32>,
) -> Result<()> {
    let Some(min_ver) = min_record_version else {
        return Ok(());
    };
    let mut unbackfilled: HashMap<&str, u32> = HashMap::new();
    for lens in lenses {
        if let LensStep::JsAdditive {
            target_fields,
            backfill: false,
            ..
        } = &lens.step
        {
            if min_ver < lens.to_version {
                for tf in target_fields {
                    unbackfilled.insert(tf.as_str(), lens.to_version);
                }
            }
        }
    }
    if unbackfilled.is_empty() {
        return Ok(());
    }

    let mut referenced = HashSet::new();
    if let Some(f) = filter_str {
        if let Some(ast) = filter::parse(f)? {
            collect_filter_fields(&ast, &mut referenced);
        }
    }
    if let Some(ob) = order_by {
        for part in ob.split(',') {
            let field = part.split_whitespace().next().unwrap_or("");
            if !field.is_empty() {
                referenced.insert(field.to_string());
            }
        }
    }

    for path in referenced {
        let root = path.split('.').next().unwrap_or(&path);
        if let Some(ver) = unbackfilled.get(root) {
            return Err(Error::FailedPrecondition(format!(
                "field \"{root}\" is lazily computed by a js_additive lens (v{ver}) and has un-backfilled records; re-propose with backfill: true to filter or sort by \"{root}\""
            )));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// SQLite persistence helpers (transactional & Store methods)
// ---------------------------------------------------------------------------

pub(crate) fn collection_schema_version_conn(conn: &Connection, name: &str) -> Result<u32> {
    if name == "people" {
        return Ok(1);
    }
    let ver: Option<i64> = conn
        .query_row(
            "SELECT schema_version FROM collections WHERE name = ?1",
            params![name],
            |r| r.get(0),
        )
        .optional()?;
    Ok(ver.unwrap_or(1).max(1) as u32)
}

pub(crate) fn collection_lenses_conn(conn: &Connection, collection: &str) -> Result<Vec<StoredLens>> {
    let mut stmt = conn.prepare(
        "SELECT id, collection, from_version, to_version, proposal_id, kind, spec_json, create_time
         FROM collection_lenses
         WHERE collection = ?1
         ORDER BY from_version ASC, to_version ASC, create_time ASC, id ASC",
    )?;
    let rows = stmt.query_map(params![collection], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, String>(7)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, coll, from_v, to_v, proposal_id, _kind, spec_json, create_time) = row?;
        let step: LensStep = serde_json::from_str(&spec_json)
            .map_err(|e| Error::Internal(format!("stored lens {id} is invalid: {e}")))?;
        out.push(StoredLens {
            id,
            collection: coll,
            from_version: from_v.max(1) as u32,
            to_version: to_v.max(1) as u32,
            proposal_id,
            step,
            create_time,
        });
    }
    Ok(out)
}

pub(crate) fn insert_lens_conn(
    conn: &Connection,
    collection: &str,
    from_version: u32,
    to_version: u32,
    proposal_id: Option<&str>,
    step: &LensStep,
) -> Result<StoredLens> {
    let id = ids::generate("ln");
    let kind = match step {
        LensStep::Declarative { .. } => "declarative",
        LensStep::JsAdditive { .. } => "js_additive",
    };
    let spec_json =
        serde_json::to_string(step).map_err(|e| Error::Internal(format!("serialize lens: {e}")))?;
    let now = timefmt::now();
    conn.execute(
        "INSERT INTO collection_lenses (id, collection, from_version, to_version, proposal_id, kind, spec_json, create_time)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            id,
            collection,
            from_version as i64,
            to_version as i64,
            proposal_id,
            kind,
            spec_json,
            now
        ],
    )?;
    Ok(StoredLens {
        id,
        collection: collection.to_string(),
        from_version,
        to_version,
        proposal_id: proposal_id.map(str::to_string),
        step: step.clone(),
        create_time: now,
    })
}

pub(crate) fn delete_lenses_for_step_conn(
    conn: &Connection,
    collection: &str,
    from_version: u32,
    to_version: u32,
) -> Result<()> {
    conn.execute(
        "DELETE FROM collection_lenses WHERE collection = ?1 AND from_version = ?2 AND to_version = ?3",
        params![collection, from_version as i64, to_version as i64],
    )?;
    Ok(())
}

pub(crate) fn record_proposal_collection_conn(
    conn: &Connection,
    proposal_id: &str,
    collection: &str,
    from_version: u32,
    to_version: u32,
) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO proposal_collections (proposal_id, collection, from_version, to_version)
         VALUES (?1, ?2, ?3, ?4)",
        params![proposal_id, collection, from_version as i64, to_version as i64],
    )?;
    Ok(())
}

pub(crate) fn min_record_version_conn(conn: &Connection, collection: &str) -> Result<Option<u32>> {
    let min_v: Option<i64> = conn
        .query_row(
            "SELECT MIN(schema_version) FROM records WHERE collection = ?1 AND delete_time IS NULL",
            params![collection],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(min_v.map(|v| v.max(1) as u32))
}

impl Store {
    /// Returns the current `schema_version` of a household collection (1 for `people` or new collections).
    pub fn collection_schema_version(&self, name: &str) -> Result<u32> {
        let conn = self.conn();
        collection_schema_version_conn(&conn, name)
    }

    /// Returns all persisted lens steps for a household collection in version order.
    pub fn collection_lenses(&self, collection: &str) -> Result<Vec<StoredLens>> {
        let conn = self.conn();
        collection_lenses_conn(&conn, collection)
    }

    /// Returns the schema evolution history for a household collection from applied/reverted proposals.
    pub fn collection_history(&self, collection: &str) -> Result<Vec<CollectionHistoryEntry>> {
        let conn = self.conn();
        let all_lenses = collection_lenses_conn(&conn, collection)?;
        let mut stmt = conn.prepare(
            "SELECT pc.proposal_id, p.title, p.summary, p.proposer, p.state, p.decider, p.decide_time,
                    pc.from_version, pc.to_version
             FROM proposal_collections pc
             JOIN proposals p ON p.id = pc.proposal_id
             WHERE pc.collection = ?1
             ORDER BY pc.to_version DESC, p.create_time DESC",
        )?;
        let rows = stmt.query_map(params![collection], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (pid, title, summary, proposer, state, decider, decide_time, from_v, to_v) = row?;
            let from_version = from_v.max(1) as u32;
            let to_version = to_v.max(1) as u32;
            let lenses = all_lenses
                .iter()
                .filter(|l| l.from_version == from_version && l.to_version == to_version)
                .cloned()
                .collect();
            out.push(CollectionHistoryEntry {
                proposal_path: format!("proposals/{pid}"),
                proposal_id: pid,
                title,
                summary,
                proposer,
                state,
                decider,
                decide_time,
                collection: collection.to_string(),
                from_version,
                to_version,
                lenses,
            });
        }
        Ok(out)
    }

    /// Inserts a lens step directly (used by tests and proposal execution).
    pub fn insert_collection_lens(
        &self,
        collection: &str,
        from_version: u32,
        to_version: u32,
        proposal_id: Option<&str>,
        step: &LensStep,
    ) -> Result<StoredLens> {
        let conn = self.conn();
        insert_lens_conn(&conn, collection, from_version, to_version, proposal_id, step)
    }

    /// Records a proposal's schema version transition in the `proposal_collections` ledger.
    pub fn record_proposal_collection(
        &self,
        proposal_id: &str,
        collection: &str,
        from_version: u32,
        to_version: u32,
    ) -> Result<()> {
        let conn = self.conn();
        record_proposal_collection_conn(&conn, proposal_id, collection, from_version, to_version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{Field, Kind};
    use serde_json::json;

    fn sample_collection(name: &str, fields: Vec<Field>) -> Collection {
        Collection {
            name: name.into(),
            type_name: name.into(),
            id_prefix: "re".into(),
            description: String::new(),
            fields,
        }
    }

    fn field(name: &str, kind: Kind) -> Field {
        Field {
            name: name.into(),
            kind,
            required: false,
            description: String::new(),
        }
    }

    #[test]
    fn declarative_lens_ops_round_trip_forward_and_backward() {
        let ops = vec![
            LensOp::RenameField {
                from: "prep".into(),
                to: "duration".into(),
            },
            LensOp::SetDefault {
                field: "servings".into(),
                value: json!(4),
            },
            LensOp::MapEnum {
                field: "status".into(),
                forward: BTreeMap::from([("todo".into(), "open".into())]),
                backward: BTreeMap::from([("open".into(), "todo".into())]),
                default_forward: None,
                default_backward: None,
            },
            LensOp::WrapArray {
                field: "tags".into(),
            },
            LensOp::ConvertMoney {
                field: "cost".into(),
                default_currency: "USD".into(),
            },
            LensOp::MoveToExt {
                field: "legacy_note".into(),
                namespace: "recipes".into(),
                ext_key: "note".into(),
            },
            LensOp::PromoteFromExt {
                namespace: "recipes".into(),
                ext_key: "rating".into(),
                field: "stars".into(),
            },
        ];
        let lens = StoredLens {
            id: "ln_1".into(),
            collection: "recipes".into(),
            from_version: 1,
            to_version: 2,
            proposal_id: None,
            step: LensStep::Declarative { ops },
            create_time: "2026-01-01T00:00:00Z".into(),
        };

        let mut data: Map<String, Value> = serde_json::from_value(json!({
            "prep": 15,
            "status": "todo",
            "tags": "dinner",
            "cost": 12.5,
            "legacy_note": "grandma's recipe",
            "ext": { "recipes": { "rating": 5 } }
        }))
        .unwrap();

        let original = data.clone();
        project_record_data(&mut data, 1, 2, std::slice::from_ref(&lens), None).unwrap();
        assert_eq!(data["duration"], json!(15));
        assert!(!data.contains_key("prep"));
        assert_eq!(data["servings"], json!(4));
        assert_eq!(data["status"], json!("open"));
        assert_eq!(data["tags"], json!(["dinner"]));
        assert_eq!(
            data["cost"],
            json!({"amount": 12.5, "currency_code": "USD"})
        );
        assert_eq!(data["stars"], json!(5));
        assert_eq!(data["ext"]["recipes"]["note"], json!("grandma's recipe"));

        // Reverse projection restores the exact v1 shape!
        project_record_data(&mut data, 2, 1, &[lens], None).unwrap();
        assert_eq!(data, original);
    }

    #[test]
    fn multi_hop_lenses_project_v1_to_v3_and_back() {
        let l1 = StoredLens {
            id: "ln_1".into(),
            collection: "recipes".into(),
            from_version: 1,
            to_version: 2,
            proposal_id: None,
            step: LensStep::Declarative {
                ops: vec![LensOp::RenameField {
                    from: "name".into(),
                    to: "title".into(),
                }],
            },
            create_time: "2026-01-01T00:00:00Z".into(),
        };
        let l2 = StoredLens {
            id: "ln_2".into(),
            collection: "recipes".into(),
            from_version: 2,
            to_version: 3,
            proposal_id: None,
            step: LensStep::Declarative {
                ops: vec![LensOp::RenameField {
                    from: "title".into(),
                    to: "label".into(),
                }],
            },
            create_time: "2026-01-02T00:00:00Z".into(),
        };
        let lenses = vec![l1, l2];
        let mut data: Map<String, Value> = serde_json::from_value(json!({"name": "Chili"})).unwrap();
        project_record_data(&mut data, 1, 3, &lenses, None).unwrap();
        assert_eq!(data.get("label"), Some(&json!("Chili")));
        assert!(!data.contains_key("name"));
        assert!(!data.contains_key("title"));

        project_record_data(&mut data, 3, 1, &lenses, None).unwrap();
        assert_eq!(data.get("name"), Some(&json!("Chili")));
    }

    #[test]
    fn js_additive_validation_rejects_overwriting_existing_field() {
        let old = sample_collection("recipes", vec![field("prep_time", Kind::String)]);
        let new = sample_collection(
            "recipes",
            vec![
                field("prep_time", Kind::String),
                field("prep_time_minutes", Kind::Number),
            ],
        );

        let bad = vec![LensStep::JsAdditive {
            target_fields: vec!["prep_time".into()],
            script: "export function compute(r) { return { prep_time: '10' }; }".into(),
            backfill: false,
        }];
        let err = validate_lens_steps(&bad, Some(&old), &new).unwrap_err();
        assert!(err.to_string().contains("additive-only"));

        let good = vec![LensStep::JsAdditive {
            target_fields: vec!["prep_time_minutes".into()],
            script: "export function compute(r) { return { prep_time_minutes: 10 }; }".into(),
            backfill: false,
        }];
        validate_lens_steps(&good, Some(&old), &new).unwrap();
    }

    #[test]
    fn lens_columns_rewrites_cel_filter_for_mixed_versions() {
        let lens = StoredLens {
            id: "ln_1".into(),
            collection: "recipes".into(),
            from_version: 1,
            to_version: 2,
            proposal_id: None,
            step: LensStep::Declarative {
                ops: vec![
                    LensOp::RenameField {
                        from: "prep".into(),
                        to: "duration".into(),
                    },
                    LensOp::MapEnum {
                        field: "status".into(),
                        forward: BTreeMap::from([("todo".into(), "open".into())]),
                        backward: BTreeMap::from([("open".into(), "todo".into())]),
                        default_forward: None,
                        default_backward: None,
                    },
                ],
            },
            create_time: "2026-01-01T00:00:00Z".into(),
        };
        let cols = LensColumns {
            current_version: 2,
            lenses: &[lens],
        };
        let dur_sql = cols.column("duration").unwrap();
        assert!(dur_sql.contains("schema_version < 2"));
        assert!(dur_sql.contains("$.prep"));
        assert!(dur_sql.contains("$.duration"));

        let status_sql = cols.column("status").unwrap();
        assert!(status_sql.contains("WHEN 'todo' THEN 'open'"));
    }

    #[test]
    fn unbackfilled_js_query_check_blocks_filter_when_old_rows_exist() {
        let lens = StoredLens {
            id: "ln_1".into(),
            collection: "recipes".into(),
            from_version: 1,
            to_version: 2,
            proposal_id: None,
            step: LensStep::JsAdditive {
                target_fields: vec!["prep_time_minutes".into()],
                script: "export function compute(r) { return { prep_time_minutes: 10 }; }".into(),
                backfill: false,
            },
            create_time: "2026-01-01T00:00:00Z".into(),
        };
        let err = check_query_for_unbackfilled_js(
            Some("prep_time_minutes >= 10"),
            None,
            std::slice::from_ref(&lens),
            Some(1),
        )
        .unwrap_err();
        assert!(err.to_string().contains("backfill: true"));

        // Allowed when all rows are already at v2.
        check_query_for_unbackfilled_js(
            Some("prep_time_minutes >= 10"),
            None,
            &[lens],
            Some(2),
        )
        .unwrap();
    }
}

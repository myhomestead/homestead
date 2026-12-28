//! Dynamic collection schemas and the sole built-in record collection (`users`).
//!
//! Each collection holds one schema. A record's top level may only hold that
//! collection's fields; anything app-specific goes under `ext.<app namespace>`.
//! Custom collections are persisted in SQLite (`collections` table) and
//! registered dynamically via [`crate::Store::register_collection`].

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

use crate::{ids, timefmt, Error, Result};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS collections (
    name         TEXT PRIMARY KEY,
    parent       TEXT,
    type_name    TEXT NOT NULL,
    id_prefix    TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    fields       TEXT NOT NULL,
    created_by   TEXT NOT NULL,
    create_time  TEXT NOT NULL,
    update_time  TEXT NOT NULL
);
"#;

pub const MAX_IDENT_LEN: usize = 48;
const MAX_KIND_DEPTH: usize = 16;

/// System/API route prefixes and active service scope prefixes that cannot be
/// registered as top-level custom collections.
pub const RESERVED_COLLECTION_NAMES: &[&str] = &[
    "users",
    "superusers",
    "auth",
    "blobs",
    "apps",
    "sessions",
    "proposals",
    "operations",
    "links",
    "schema",
    "backups",
    "changes",
    "types",
    "homestead",
    "auth-events",
    "access-log",
    "agent-connections",
    "oauth-requests",
    "ai",
    "groups",
    "grants",
    "workers",
    "hooks",
    "actions",
    "invocations",
    "search",
    "capabilities",
    "device-authorizations",
    "blueprints",
];

/// Subcollection leaf segments that collide with built-in per-record subroutes.
pub const RESERVED_SUBCOLLECTION_SEGMENTS: &[&str] = &["revisions", "grants"];

/// Additional subcollection leaf segments reserved directly under built-in `users`.
pub const USERS_RESERVED_SUBCOLLECTION_SEGMENTS: &[&str] = &["devices", "passkeys"];

/// Top-level record envelope keys managed by `Store` / `Resource::to_json`.
pub const RESERVED_FIELD_NAMES: &[&str] = &[
    "path",
    "parent",
    "id",
    "owner",
    "created_by",
    "create_time",
    "update_time",
    "delete_time",
    "etag",
    "ext",
];

const MAX_REGEX_SIZE_BYTES: usize = 1 << 20;
const MAX_REGEX_CACHE_ENTRIES: usize = 512;

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case", tag = "kind", from = "KindWire")]
pub enum Kind {
    String {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_length: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_length: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern: Option<String>,
    },
    /// A string limited to a fixed set of values.
    Enum {
        values: Vec<String>,
    },
    Number {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        minimum: Option<Number>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        maximum: Option<Number>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exclusive_minimum: Option<Number>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exclusive_maximum: Option<Number>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        multiple_of: Option<Number>,
    },
    /// A whole number (JSON integer).
    Integer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        minimum: Option<Number>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        maximum: Option<Number>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exclusive_minimum: Option<Number>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exclusive_maximum: Option<Number>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        multiple_of: Option<Number>,
    },
    Bool,
    /// An RFC 3339 timestamp, stored in canonical UTC form.
    Timestamp,
    /// `{"amount": 412.88, "currency_code": "USD"}`.
    Money,
    /// A resource path into the named collection (top-level or parent-qualified),
    /// such as `users/june` or `projects/pr1/tasks/ta1`.
    Reference {
        collection: String,
    },
    Array {
        of: Box<Kind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_items: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_items: Option<usize>,
        #[serde(default, skip_serializing_if = "is_false")]
        unique_items: bool,
    },
    /// A nested structured object with its own typed fields.
    Object {
        fields: Vec<Field>,
    },
}

/// Wire helper so unit variants (`bool`, `timestamp`, `money`) also enforce
/// `deny_unknown_fields` under `#[serde(tag = "kind")]` + `#[serde(flatten)]`.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
enum KindWire {
    String {
        #[serde(default)]
        min_length: Option<usize>,
        #[serde(default)]
        max_length: Option<usize>,
        #[serde(default)]
        pattern: Option<String>,
    },
    Enum {
        values: Vec<String>,
    },
    Number {
        #[serde(default)]
        minimum: Option<Number>,
        #[serde(default)]
        maximum: Option<Number>,
        #[serde(default)]
        exclusive_minimum: Option<Number>,
        #[serde(default)]
        exclusive_maximum: Option<Number>,
        #[serde(default)]
        multiple_of: Option<Number>,
    },
    Integer {
        #[serde(default)]
        minimum: Option<Number>,
        #[serde(default)]
        maximum: Option<Number>,
        #[serde(default)]
        exclusive_minimum: Option<Number>,
        #[serde(default)]
        exclusive_maximum: Option<Number>,
        #[serde(default)]
        multiple_of: Option<Number>,
    },
    Bool {},
    Timestamp {},
    Money {},
    Reference {
        collection: String,
    },
    Array {
        of: Box<Kind>,
        #[serde(default)]
        min_items: Option<usize>,
        #[serde(default)]
        max_items: Option<usize>,
        #[serde(default)]
        unique_items: bool,
    },
    Object {
        fields: Vec<Field>,
    },
}

impl From<KindWire> for Kind {
    fn from(wire: KindWire) -> Self {
        match wire {
            KindWire::String {
                min_length,
                max_length,
                pattern,
            } => Self::String {
                min_length,
                max_length,
                pattern,
            },
            KindWire::Enum { values } => Self::Enum { values },
            KindWire::Number {
                minimum,
                maximum,
                exclusive_minimum,
                exclusive_maximum,
                multiple_of,
            } => Self::Number {
                minimum,
                maximum,
                exclusive_minimum,
                exclusive_maximum,
                multiple_of,
            },
            KindWire::Integer {
                minimum,
                maximum,
                exclusive_minimum,
                exclusive_maximum,
                multiple_of,
            } => Self::Integer {
                minimum,
                maximum,
                exclusive_minimum,
                exclusive_maximum,
                multiple_of,
            },
            KindWire::Bool {} => Self::Bool,
            KindWire::Timestamp {} => Self::Timestamp,
            KindWire::Money {} => Self::Money,
            KindWire::Reference { collection } => Self::Reference { collection },
            KindWire::Array {
                of,
                min_items,
                max_items,
                unique_items,
            } => Self::Array {
                of,
                min_items,
                max_items,
                unique_items,
            },
            KindWire::Object { fields } => Self::Object { fields },
        }
    }
}

impl Kind {
    /// Unconstrained string kind.
    pub fn string() -> Self {
        Self::String {
            min_length: None,
            max_length: None,
            pattern: None,
        }
    }

    /// Unconstrained number kind.
    pub fn number() -> Self {
        Self::Number {
            minimum: None,
            maximum: None,
            exclusive_minimum: None,
            exclusive_maximum: None,
            multiple_of: None,
        }
    }

    /// Unconstrained integer kind.
    pub fn integer() -> Self {
        Self::Integer {
            minimum: None,
            maximum: None,
            exclusive_minimum: None,
            exclusive_maximum: None,
            multiple_of: None,
        }
    }

    /// Unconstrained array kind.
    pub fn array(of: Kind) -> Self {
        Self::Array {
            of: Box::new(of),
            min_items: None,
            max_items: None,
            unique_items: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Field {
    pub name: String,
    #[serde(flatten)]
    pub kind: Kind,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub description: String,
    /// Optional opt-out from FTS5 and semantic search indexing (`Some(false)` excludes this field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub searchable: Option<bool>,
    /// Static default value applied on record creation when omitted or null.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// When true on a `string` or `timestamp` field, stamps the current RFC 3339 UTC
    /// timestamp on record creation when omitted or null.
    #[serde(default, skip_serializing_if = "is_false")]
    pub default_now: bool,
    /// When true, once set to a non-null value on a record, the field cannot be changed
    /// or cleared on update (same-value echoes and omitting the field remain allowed).
    #[serde(default, skip_serializing_if = "is_false")]
    pub immutable: bool,
}

impl Field {
    /// Creates an optional field with no description, defaults, or immutability flags.
    pub fn new(name: impl Into<String>, kind: Kind) -> Self {
        Self {
            name: name.into(),
            kind,
            required: false,
            description: String::new(),
            searchable: None,
            default: None,
            default_now: false,
            immutable: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Collection {
    /// Canonical collection key: top-level segment (`recipes`) or parent-qualified key
    /// (`projects/tasks`, `users/notes`). On registration, callers may pass just the leaf
    /// segment (`tasks`) alongside `parent: Some("projects")` and `Store` normalizes `name`.
    pub name: String,
    /// Optional parent collection key (`projects`, `projects/milestones`, or built-in `users`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Singular type name, such as `recipe` or `project-task`. Defaults to leaf segment when omitted.
    #[serde(default)]
    pub type_name: String,
    /// Two-letter prefix for generated IDs (derived from leaf segment if empty).
    #[serde(default)]
    pub id_prefix: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub fields: Vec<Field>,
    /// Optional per-collection CEL access & proposal policy rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<crate::policy::CollectionPolicy>,
}

/// Built-in Homestead Auth v2 `users` collection (`users/{id}`).
///
/// Stores application end-user profiles; credentials (`auth_passwords`,
/// `passkeys`, `auth_verification_tokens`) live in separate private auth tables
/// and never appear in record JSON or change feeds.
pub fn users_collection() -> Collection {
    let mut fields_policy = std::collections::BTreeMap::new();
    fields_policy.insert(
        "email_verified".into(),
        crate::policy::FieldPolicy {
            read: None,
            write: Some("actor.is_superuser".into()),
            require_proposal: None,
        },
    );
    fields_policy.insert(
        "disabled".into(),
        crate::policy::FieldPolicy {
            read: None,
            write: Some("actor.is_superuser".into()),
            require_proposal: None,
        },
    );
    Collection {
        name: "users".into(),
        parent: None,
        type_name: "user".into(),
        id_prefix: "us".into(),
        description: "Application user accounts".into(),
        fields: vec![
            Field {
                description: "Unique case-insensitive email address".into(),
                ..Field::new("email", Kind::string())
            },
            Field {
                description: "Whether the user's email address has been verified".into(),
                ..Field::new("email_verified", Kind::Bool)
            },
            Field {
                required: true,
                description: "Display name".into(),
                ..Field::new("display_name", Kind::string())
            },
            Field {
                description: "Avatar URL or blobs/{id} reference".into(),
                ..Field::new("avatar", Kind::string())
            },
            Field {
                description: "When true, the user cannot sign in and active sessions are invalid"
                    .into(),
                ..Field::new("disabled", Kind::Bool)
            },
        ],
        policy: Some(crate::policy::CollectionPolicy {
            default_posture: Some(crate::policy::DefaultPosture::OwnerAndGrants),
            read: Some(crate::policy::VerbPolicy {
                allow: Some(
                    "actor.path == record.path || actor.is_superuser || has_grant(actor, record, \"read\")"
                        .into(),
                ),
                ..Default::default()
            }),
            create: Some(crate::policy::VerbPolicy {
                allow: Some("actor.is_superuser".into()),
                ..Default::default()
            }),
            update: Some(crate::policy::VerbPolicy {
                allow: Some("actor.path == record.path || actor.is_superuser".into()),
                ..Default::default()
            }),
            delete: Some(crate::policy::VerbPolicy {
                allow: Some("actor.is_superuser".into()),
                ..Default::default()
            }),
            approve: None,
            fields: fields_policy,
        }),
    }
}

/// Core field names on `users` that cannot be removed when extending the `users` schema.
pub const USERS_CORE_FIELDS: &[&str] = &[
    "email",
    "email_verified",
    "display_name",
    "avatar",
    "disabled",
];

/// Checks AEP-140 snake_case field identifier syntax: 1..=48 lowercase ASCII
/// letters, digits, or underscores, starting with a lowercase ASCII letter.
pub fn is_identifier(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_IDENT_LEN
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

/// Checks AEP-122 collection segment / AEP-4 type_name syntax: 1..=48 lowercase ASCII
/// letters, digits, hyphens (kebab-case), or underscores (legacy snake_case),
/// starting with a lowercase ASCII letter and not ending with a hyphen.
pub fn is_collection_segment(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_IDENT_LEN
        && bytes[0].is_ascii_lowercase()
        && !s.ends_with('-')
        && !s.contains("--")
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// Validates a custom collection key (top-level or parent-qualified, AEP-122 syntax and not reserved).
pub fn validate_collection_name(name: &str) -> Result<()> {
    validate_collection_key(name)
}

/// Validates a parent-qualified custom collection key (`recipes`, `work-items`,
/// `projects/tasks`, `users/notes`, `projects/milestones/work-items`).
pub fn validate_collection_key(key: &str) -> Result<()> {
    if key.is_empty() || key.starts_with('/') || key.ends_with('/') {
        return Err(Error::invalid(format!(
            "collection name \"{key}\" must not be empty or have leading/trailing slashes"
        )));
    }
    let segs: Vec<&str> = key.split('/').collect();
    if segs.len() > crate::paths::MAX_COLLECTION_DEPTH {
        return Err(Error::invalid(format!(
            "collection \"{key}\" exceeds maximum nesting depth of {}",
            crate::paths::MAX_COLLECTION_DEPTH
        )));
    }

    if segs.len() == 1 {
        let root = segs[0];
        if RESERVED_COLLECTION_NAMES.contains(&root) {
            return Err(Error::invalid(format!(
                "collection name \"{root}\" is reserved"
            )));
        }
        if !is_collection_segment(root) {
            return Err(Error::invalid(format!(
                "collection name \"{root}\" must be 1-{MAX_IDENT_LEN} lowercase letters, digits, hyphens, or underscores starting with a letter and not ending with a hyphen"
            )));
        }
        return Ok(());
    }

    // Nested collection key: root may be built-in `users` or any valid non-reserved top-level segment.
    let root = segs[0];
    if root != "users" {
        if RESERVED_COLLECTION_NAMES.contains(&root) {
            return Err(Error::invalid(format!(
                "parent collection name \"{root}\" is reserved"
            )));
        }
        if !is_collection_segment(root) {
            return Err(Error::invalid(format!(
                "parent collection segment \"{root}\" is invalid"
            )));
        }
    }

    for (idx, &seg) in segs.iter().enumerate().skip(1) {
        if !is_collection_segment(seg) {
            return Err(Error::invalid(format!(
                "subcollection segment \"{seg}\" in \"{key}\" must be 1-{MAX_IDENT_LEN} lowercase letters, digits, hyphens, or underscores starting with a letter and not ending with a hyphen"
            )));
        }
        if RESERVED_SUBCOLLECTION_SEGMENTS.contains(&seg) {
            return Err(Error::invalid(format!(
                "subcollection segment \"{seg}\" is reserved"
            )));
        }
        if idx == 1 && root == "users" && USERS_RESERVED_SUBCOLLECTION_SEGMENTS.contains(&seg) {
            return Err(Error::invalid(format!(
                "subcollection \"users/{seg}\" is reserved"
            )));
        }
    }
    Ok(())
}

/// True if `name` is a valid record collection key for scopes, references, or triggers:
/// either built-in `"users"` or a valid non-reserved custom collection key (top-level or nested).
pub fn is_valid_collection_ref(name: &str) -> bool {
    name == "users" || validate_collection_key(name).is_ok()
}

/// Derives a valid 2-letter lowercase ASCII `id_prefix` from a collection name or key.
pub fn derive_id_prefix(name: &str) -> String {
    let seg = crate::paths::collection_segment(name);
    let mut letters: String = seg
        .chars()
        .filter(|c| c.is_ascii_lowercase())
        .take(2)
        .collect();
    while letters.len() < 2 {
        letters.push('x');
    }
    letters
}

/// Resolves `(canonical_name, normalized_parent)` from a [`Collection`] spec,
/// enforcing consistency between `spec.name` and `spec.parent`.
fn resolve_name_and_parent(spec: &Collection) -> Result<(String, Option<String>)> {
    let parent = spec
        .parent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    match parent {
        Some(parent_key) => {
            if !is_valid_collection_ref(&parent_key) {
                return Err(Error::invalid(format!(
                    "parent collection \"{parent_key}\" is not a valid collection key"
                )));
            }
            let full_name = if spec.name.contains('/') {
                let Some((prefix, leaf)) = spec.name.rsplit_once('/') else {
                    unreachable!();
                };
                if prefix != parent_key {
                    return Err(Error::invalid(format!(
                        "collection name \"{}\" does not match parent \"{parent_key}\"",
                        spec.name
                    )));
                }
                if leaf.is_empty() {
                    return Err(Error::invalid("collection segment must not be empty"));
                }
                spec.name.clone()
            } else {
                format!("{parent_key}/{}", spec.name)
            };
            validate_collection_key(&full_name)?;
            Ok((full_name, Some(parent_key)))
        }
        None => {
            validate_collection_key(&spec.name)?;
            let derived_parent = crate::paths::collection_parent_key(&spec.name).map(str::to_string);
            Ok((spec.name.clone(), derived_parent))
        }
    }
}

/// Validates a custom collection specification before registration or update.
pub fn validate_collection_spec(spec: &Collection) -> Result<()> {
    let _ = resolve_name_and_parent(spec)?;
    if !spec.type_name.is_empty() && !is_collection_segment(&spec.type_name) {
        return Err(Error::invalid(format!(
            "type_name \"{}\" must be 1-{MAX_IDENT_LEN} lowercase letters, digits, hyphens, or underscores starting with a letter and not ending with a hyphen",
            spec.type_name
        )));
    }
    let valid_prefix =
        spec.id_prefix.len() == 2 && spec.id_prefix.bytes().all(|b| b.is_ascii_lowercase());
    if !spec.id_prefix.is_empty() && !valid_prefix {
        return Err(Error::invalid(format!(
            "id_prefix \"{}\" must be 2 lowercase ASCII letters",
            spec.id_prefix
        )));
    }
    validate_fields(&spec.fields, true, 0)?;
    if let Some(policy) = &spec.policy {
        policy.validate()?;
    }
    Ok(())
}

/// Validates a collection spec and fills in derived defaults (`name`, `parent`, `id_prefix`, `type_name`).
pub fn normalize_collection_spec(spec: &Collection) -> Result<Collection> {
    validate_collection_spec(spec)?;
    let (canonical_name, canonical_parent) = resolve_name_and_parent(spec)?;
    let mut out = spec.clone();
    out.name = canonical_name;
    out.parent = canonical_parent;
    if out.type_name.is_empty() {
        out.type_name = out.segment().to_string();
    }
    if out.id_prefix.is_empty() {
        out.id_prefix = derive_id_prefix(out.segment());
    }
    if out
        .policy
        .as_ref()
        .is_some_and(crate::policy::CollectionPolicy::is_empty)
    {
        out.policy = None;
    }
    Ok(out)
}

fn compile_pattern(pattern: &str) -> Result<regex::Regex> {
    static CACHE: OnceLock<Mutex<HashMap<String, regex::Regex>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(re) = guard.get(pattern) {
            return Ok(re.clone());
        }
    }
    let re = regex::RegexBuilder::new(pattern)
        .size_limit(MAX_REGEX_SIZE_BYTES)
        .build()
        .map_err(|e| Error::invalid(format!("pattern \"{pattern}\" is not a valid regex: {e}")))?;
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_REGEX_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(pattern.to_string(), re.clone());
    }
    Ok(re)
}

fn cmp_json_numbers(a: &Number, b: &Number) -> Option<Ordering> {
    if let (Some(ai), Some(bi)) = (a.as_i64(), b.as_i64()) {
        return Some(ai.cmp(&bi));
    }
    if let (Some(au), Some(bu)) = (a.as_u64(), b.as_u64()) {
        return Some(au.cmp(&bu));
    }
    if let (Some(ai), Some(_bu)) = (a.as_i64(), b.as_u64()) {
        if ai < 0 {
            return Some(Ordering::Less);
        }
    }
    if let (Some(_au), Some(bi)) = (a.as_u64(), b.as_i64()) {
        if bi < 0 {
            return Some(Ordering::Greater);
        }
    }
    a.as_f64()?.partial_cmp(&b.as_f64()?)
}

fn is_json_integer(n: &Number) -> bool {
    if n.is_i64() || n.is_u64() {
        return true;
    }
    n.as_f64().is_some_and(|f| f.is_finite() && f.fract() == 0.0)
}

fn json_values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => cmp_json_numbers(x, y) == Some(Ordering::Equal),
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y.iter())
                    .all(|(av, bv)| json_values_equal(av, bv))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|yv| json_values_equal(v, yv)))
        }
        _ => false,
    }
}

fn canonical_json_key(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                format!("n:{i}")
            } else if let Some(u) = n.as_u64() {
                format!("n:{u}")
            } else if let Some(f) = n.as_f64() {
                if f == 0.0 {
                    "n:0".to_string()
                } else if f.is_finite()
                    && f.fract() == 0.0
                    && f.abs() <= 9_007_199_254_740_991.0
                {
                    format!("n:{}", f as i64)
                } else {
                    format!("f:{}", f.to_bits())
                }
            } else {
                format!("r:{n}")
            }
        }
        Value::String(s) => serde_json::to_string(s).unwrap_or_default(),
        Value::Array(arr) => {
            let mut out = String::from("[");
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json_key(item));
            }
            out.push(']');
            out
        }
        Value::Object(obj) => {
            let mut entries: Vec<(&String, &Value)> = obj.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            let mut out = String::from("{");
            for (i, (k, val)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                out.push_str(&canonical_json_key(val));
            }
            out.push('}');
            out
        }
    }
}

fn validate_numeric_constraints(
    at: &str,
    minimum: Option<&Number>,
    maximum: Option<&Number>,
    exclusive_minimum: Option<&Number>,
    exclusive_maximum: Option<&Number>,
    multiple_of: Option<&Number>,
) -> Result<()> {
    for (label, opt) in [
        ("minimum", minimum),
        ("maximum", maximum),
        ("exclusive_minimum", exclusive_minimum),
        ("exclusive_maximum", exclusive_maximum),
        ("multiple_of", multiple_of),
    ] {
        if let Some(n) = opt {
            if !n.as_f64().is_some_and(f64::is_finite) {
                return Err(Error::invalid(format!(
                    "field \"{at}\" {label} must be a finite number"
                )));
            }
        }
    }
    if let Some(m) = multiple_of {
        if !m.as_f64().is_some_and(|v| v > 0.0) {
            return Err(Error::invalid(format!(
                "field \"{at}\" multiple_of must be greater than 0"
            )));
        }
    }
    if let (Some(min), Some(max)) = (minimum, maximum) {
        if cmp_json_numbers(min, max) == Some(Ordering::Greater) {
            return Err(Error::invalid(format!(
                "field \"{at}\" minimum ({min}) cannot exceed maximum ({max})"
            )));
        }
    }
    if let (Some(min), Some(ex_max)) = (minimum, exclusive_maximum) {
        if matches!(
            cmp_json_numbers(min, ex_max),
            Some(Ordering::Greater | Ordering::Equal)
        ) {
            return Err(Error::invalid(format!(
                "field \"{at}\" minimum ({min}) must be less than exclusive_maximum ({ex_max})"
            )));
        }
    }
    if let (Some(ex_min), Some(max)) = (exclusive_minimum, maximum) {
        if matches!(
            cmp_json_numbers(ex_min, max),
            Some(Ordering::Greater | Ordering::Equal)
        ) {
            return Err(Error::invalid(format!(
                "field \"{at}\" exclusive_minimum ({ex_min}) must be less than maximum ({max})"
            )));
        }
    }
    if let (Some(ex_min), Some(ex_max)) = (exclusive_minimum, exclusive_maximum) {
        if matches!(
            cmp_json_numbers(ex_min, ex_max),
            Some(Ordering::Greater | Ordering::Equal)
        ) {
            return Err(Error::invalid(format!(
                "field \"{at}\" exclusive_minimum ({ex_min}) must be less than exclusive_maximum ({ex_max})"
            )));
        }
    }
    Ok(())
}

fn validate_fields(fields: &[Field], top_level: bool, depth: usize) -> Result<()> {
    let mut seen: HashSet<&str> = HashSet::new();
    for field in fields {
        if !is_identifier(&field.name) {
            return Err(Error::invalid(format!(
                "field name \"{}\" must be 1-{MAX_IDENT_LEN} lowercase letters, digits, or underscores starting with a letter",
                field.name
            )));
        }
        if top_level && RESERVED_FIELD_NAMES.contains(&field.name.as_str()) {
            return Err(Error::invalid(format!(
                "field name \"{}\" is reserved",
                field.name
            )));
        }
        if !seen.insert(field.name.as_str()) {
            return Err(Error::invalid(format!(
                "duplicate field name \"{}\"",
                field.name
            )));
        }
        validate_kind(&field.kind, &field.name, depth + 1)?;
        if field.default.is_some() && field.default_now {
            return Err(Error::invalid(format!(
                "field \"{}\" cannot set both default and default_now",
                field.name
            )));
        }
        if field.default_now {
            if !matches!(field.kind, Kind::String { .. } | Kind::Timestamp) {
                return Err(Error::invalid(format!(
                    "field \"{}\" default_now is only supported on string and timestamp fields",
                    field.name
                )));
            }
            let mut sample = Value::String(timefmt::now());
            check(
                &field.kind,
                &mut sample,
                &format!("{}.default_now", field.name),
            )?;
        }
        if let Some(def) = &field.default {
            if def.is_null() {
                return Err(Error::invalid(format!(
                    "field \"{}\" default cannot be null",
                    field.name
                )));
            }
            let mut sample = def.clone();
            let now = timefmt::now();
            apply_defaults_in_kind(&field.kind, &mut sample, &now);
            check(&field.kind, &mut sample, &format!("{}.default", field.name))?;
        }
    }
    Ok(())
}

fn validate_kind(kind: &Kind, at: &str, depth: usize) -> Result<()> {
    if depth > MAX_KIND_DEPTH {
        return Err(Error::invalid(format!(
            "field \"{at}\" nesting exceeds maximum depth of {MAX_KIND_DEPTH}"
        )));
    }
    match kind {
        Kind::String {
            min_length,
            max_length,
            pattern,
        } => {
            if let (Some(min), Some(max)) = (min_length, max_length) {
                if min > max {
                    return Err(Error::invalid(format!(
                        "field \"{at}\" min_length ({min}) cannot exceed max_length ({max})"
                    )));
                }
            }
            if let Some(pat) = pattern {
                compile_pattern(pat).map_err(|e| {
                    Error::invalid(format!("field \"{at}\" has invalid regex {e}"))
                })?;
            }
            Ok(())
        }
        Kind::Number {
            minimum,
            maximum,
            exclusive_minimum,
            exclusive_maximum,
            multiple_of,
        }
        | Kind::Integer {
            minimum,
            maximum,
            exclusive_minimum,
            exclusive_maximum,
            multiple_of,
        } => validate_numeric_constraints(
            at,
            minimum.as_ref(),
            maximum.as_ref(),
            exclusive_minimum.as_ref(),
            exclusive_maximum.as_ref(),
            multiple_of.as_ref(),
        ),
        Kind::Bool | Kind::Timestamp | Kind::Money => Ok(()),
        Kind::Enum { values } => {
            if values.is_empty() {
                return Err(Error::invalid(format!(
                    "enum field \"{at}\" must list at least one value"
                )));
            }
            let mut seen: HashSet<&str> = HashSet::new();
            for v in values {
                if v.is_empty() {
                    return Err(Error::invalid(format!(
                        "enum field \"{at}\" cannot contain an empty value"
                    )));
                }
                if !seen.insert(v.as_str()) {
                    return Err(Error::invalid(format!(
                        "enum field \"{at}\" has duplicate value \"{v}\""
                    )));
                }
            }
            Ok(())
        }
        Kind::Reference { collection } => {
            if collection != "blobs" && !is_valid_collection_ref(collection) {
                return Err(Error::invalid(format!(
                    "reference field \"{at}\" target \"{collection}\" is not a valid collection identifier"
                )));
            }
            Ok(())
        }
        Kind::Array {
            of,
            min_items,
            max_items,
            ..
        } => {
            if let (Some(min), Some(max)) = (min_items, max_items) {
                if min > max {
                    return Err(Error::invalid(format!(
                        "field \"{at}\" min_items ({min}) cannot exceed max_items ({max})"
                    )));
                }
            }
            validate_kind(of, at, depth + 1)
        }
        Kind::Object { fields } => {
            if fields.is_empty() {
                return Err(Error::invalid(format!(
                    "object field \"{at}\" must define at least one subfield"
                )));
            }
            validate_fields(fields, false, depth + 1)
        }
    }
}

/// Collects every `Kind::Reference` target collection name recursively from a collection.
pub fn reference_targets(coll: &Collection) -> Vec<&str> {
    fn walk_kind<'a>(kind: &'a Kind, out: &mut Vec<&'a str>) {
        match kind {
            Kind::Reference { collection } => out.push(collection.as_str()),
            Kind::Array { of, .. } => walk_kind(of, out),
            Kind::Object { fields } => {
                for f in fields {
                    walk_kind(&f.kind, out);
                }
            }
            Kind::String { .. }
            | Kind::Enum { .. }
            | Kind::Number { .. }
            | Kind::Integer { .. }
            | Kind::Bool
            | Kind::Timestamp
            | Kind::Money => {}
        }
    }
    let mut out = Vec::new();
    for f in &coll.fields {
        walk_kind(&f.kind, &mut out);
    }
    out
}

/// Validates a record or blob `owner` value.
///
/// Accepts `"household"` (alias for `"groups/household"`), `"users/{id}"`,
/// `"superusers/{id}"`, `"groups/{id}"`, or `"apps/{id}"`.
pub fn validate_owner(owner: &str) -> Result<()> {
    if owner == "household" {
        return Ok(());
    }
    if let Some((prefix, id)) = owner.split_once('/') {
        if matches!(prefix, "users" | "superusers" | "groups" | "apps")
            && ids::validate(id).is_ok()
        {
            return Ok(());
        }
    }
    Err(Error::invalid(format!(
        "owner \"{owner}\" must be \"household\", \"users/{{id}}\", \"superusers/{{id}}\", \"groups/{{id}}\", or \"apps/{{id}}\""
    )))
}

/// Maps legacy `"household"` to `"groups/household"` for uniform group/owner matching.
pub fn canonical_owner(owner: &str) -> &str {
    if owner == "household" {
        "groups/household"
    } else {
        owner
    }
}

/// Returns `true` when `record_owner` matches `actor_principal` directly or belongs to
/// one of `actor_groups` (treating `"household"` and `"groups/household"` identically).
pub fn owners_match(record_owner: &str, actor_principal: &str, actor_groups: &[String]) -> bool {
    let canon = canonical_owner(record_owner);
    record_owner == actor_principal
        || canon == actor_principal
        || actor_groups.iter().any(|g| g == canon || g == record_owner)
}

pub(crate) fn is_namespace(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn apply_defaults_to_fields(fields: &[Field], data: &mut Map<String, Value>, now: &str) {
    for field in fields {
        let missing_or_null = matches!(data.get(&field.name), None | Some(Value::Null));
        if missing_or_null {
            if field.default_now {
                data.insert(field.name.clone(), Value::String(now.to_string()));
            } else if let Some(def) = &field.default {
                data.insert(field.name.clone(), def.clone());
            }
        }
        if let Some(val) = data.get_mut(&field.name) {
            apply_defaults_in_kind(&field.kind, val, now);
        }
    }
}

fn apply_defaults_in_kind(kind: &Kind, value: &mut Value, now: &str) {
    match kind {
        Kind::Object { fields } => {
            if let Some(obj) = value.as_object_mut() {
                apply_defaults_to_fields(fields, obj, now);
            }
        }
        Kind::Array { of, .. } => {
            if let Some(items) = value.as_array_mut() {
                for item in items {
                    apply_defaults_in_kind(of, item, now);
                }
            }
        }
        Kind::String { .. }
        | Kind::Enum { .. }
        | Kind::Number { .. }
        | Kind::Integer { .. }
        | Kind::Bool
        | Kind::Timestamp
        | Kind::Money
        | Kind::Reference { .. } => {}
    }
}

fn check_immutable_cleared(
    fields: &[Field],
    existing: &Map<String, Value>,
    next: Option<&Map<String, Value>>,
    prefix: &str,
) -> Result<()> {
    for field in fields {
        let prev = match existing.get(&field.name) {
            Some(v) if !v.is_null() => v,
            _ => continue,
        };
        let next_val = next.and_then(|m| m.get(&field.name)).filter(|v| !v.is_null());
        let at = format!("{prefix}.{}", field.name);
        if field.immutable && next_val.is_none() {
            return Err(Error::invalid(format!("{at} is immutable")));
        }
        if let Kind::Object {
            fields: sub_fields,
        } = &field.kind
        {
            if let Some(prev_obj) = prev.as_object() {
                let next_obj = next_val.and_then(Value::as_object);
                check_immutable_cleared(sub_fields, prev_obj, next_obj, &at)?;
            }
        }
    }
    Ok(())
}

fn check_immutable_fields(
    fields: &[Field],
    existing: &Map<String, Value>,
    next: &Map<String, Value>,
    prefix: &str,
) -> Result<()> {
    for field in fields {
        let prev = match existing.get(&field.name) {
            Some(v) if !v.is_null() => v,
            _ => continue,
        };
        let next_val = next.get(&field.name).filter(|v| !v.is_null());
        let at = format!("{prefix}.{}", field.name);
        if field.immutable {
            let unchanged = next_val.is_some_and(|nv| json_values_equal(prev, nv));
            if !unchanged {
                return Err(Error::invalid(format!("{at} is immutable")));
            }
        }
        if let Kind::Object {
            fields: sub_fields,
        } = &field.kind
        {
            if let Some(prev_obj) = prev.as_object() {
                match next_val.and_then(Value::as_object) {
                    Some(next_obj) => {
                        check_immutable_fields(sub_fields, prev_obj, next_obj, &at)?;
                    }
                    None => {
                        check_immutable_cleared(sub_fields, prev_obj, None, &at)?;
                    }
                }
            }
        }
    }
    Ok(())
}

impl Collection {
    /// Returns the leaf URL segment of this collection (`"projects/tasks"` -> `"tasks"`).
    pub fn segment(&self) -> &str {
        crate::paths::collection_segment(&self.name)
    }

    /// Returns the nesting depth (`1` for top-level, `2` for 1-level nested, etc.).
    pub fn depth(&self) -> usize {
        self.name.split('/').count()
    }

    /// Returns ancestor collection keys from nearest parent up to root.
    pub fn ancestors(&self) -> Vec<&str> {
        crate::paths::collection_key_ancestors(&self.name)
    }

    /// Returns ancestor `(segment, param_name)` pairs from root down to immediate parent
    /// for OpenAPI/AEP-4 patterns (e.g. `[("projects", "project_id")]`).
    pub fn aep_ancestor_params(&self, all_collections: &[Collection]) -> Vec<(String, String)> {
        let segs: Vec<&str> = self.name.split('/').collect();
        let mut out = Vec::with_capacity(segs.len().saturating_sub(1));
        for i in 0..segs.len().saturating_sub(1) {
            let key = segs[..=i].join("/");
            let seg = segs[i];
            let singular = all_collections
                .iter()
                .find(|c| c.name == key)
                .map(|c| {
                    if c.type_name.is_empty() {
                        c.segment().to_string()
                    } else {
                        c.type_name.clone()
                    }
                })
                .unwrap_or_else(|| {
                    if key == "users" {
                        "user".to_string()
                    } else {
                        seg.to_string()
                    }
                });
            let param = format!("{}_id", singular.replace('-', "_"));
            out.push((seg.to_string(), param));
        }
        out
    }

    /// Returns the AEP-4 / OpenAPI collection URI pattern (without `/v1/` prefix),
    /// e.g. `"projects/{project_id}/tasks"` or `"recipes"`.
    pub fn aep_collection_pattern(&self, all_collections: &[Collection]) -> String {
        let mut parts = Vec::new();
        for (seg, param) in self.aep_ancestor_params(all_collections) {
            parts.push(seg);
            parts.push(format!("{{{param}}}"));
        }
        parts.push(self.segment().to_string());
        parts.join("/")
    }

    /// Returns the AEP-4 resource path pattern,
    /// e.g. `"projects/{project_id}/tasks/{task_id}"` or `"recipes/{recipe_id}"`.
    pub fn aep_pattern(&self, all_collections: &[Collection]) -> String {
        let singular = if self.type_name.is_empty() {
            self.segment()
        } else {
            &self.type_name
        };
        let leaf_param = format!("{}_id", singular.replace('-', "_"));
        format!(
            "{}/{{{leaf_param}}}",
            self.aep_collection_pattern(all_collections)
        )
    }

    /// Populates field `default` and `default_now` values for omitted or `null` keys
    /// (for record creation only; never called on PATCH updates).
    pub fn apply_defaults(&self, data: &mut Map<String, Value>) {
        let now = timefmt::now();
        self.apply_defaults_at(data, &now);
    }

    /// Populates field `default` and `default_now` values using the provided canonical RFC 3339
    /// UTC timestamp `now`.
    pub fn apply_defaults_at(&self, data: &mut Map<String, Value>, now: &str) {
        apply_defaults_to_fields(&self.fields, data, now);
    }

    /// Checks a record's fields, constraints, and normalizes timestamps in place.
    pub fn validate(&self, data: &mut Map<String, Value>) -> Result<()> {
        for key in data.keys() {
            if key != "ext" && !self.fields.iter().any(|f| f.name == *key) {
                return Err(Error::invalid(format!(
                    "{} has no field \"{key}\"; put app-specific fields under ext.<app>",
                    self.type_name
                )));
            }
        }
        for field in &self.fields {
            match data.get_mut(&field.name) {
                None | Some(Value::Null) => {
                    if field.required {
                        return Err(Error::invalid(format!(
                            "{}.{} is required",
                            self.type_name, field.name
                        )));
                    }
                    data.remove(&field.name);
                }
                Some(value) => check(
                    &field.kind,
                    value,
                    &format!("{}.{}", self.type_name, field.name),
                )?,
            }
        }
        if let Some(ext) = data.get("ext") {
            let ext = ext
                .as_object()
                .ok_or_else(|| Error::invalid("ext must be an object keyed by app namespace"))?;
            for (ns, fields) in ext {
                if !is_namespace(ns) || !fields.is_object() {
                    return Err(Error::invalid(format!(
                        "ext.{ns} must be an object under a lowercase app namespace"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Validates an update candidate against `existing`, enforcing `immutable` fields
    /// in addition to normal schema and constraint checks (without re-applying create defaults).
    pub fn validate_update(
        &self,
        existing: &Map<String, Value>,
        data: &mut Map<String, Value>,
    ) -> Result<()> {
        check_immutable_cleared(&self.fields, existing, Some(data), &self.type_name)?;
        self.validate(data)?;
        check_immutable_fields(&self.fields, existing, data, &self.type_name)?;
        Ok(())
    }
}

fn check_numeric_bounds(
    n: &Number,
    at: &str,
    minimum: Option<&Number>,
    maximum: Option<&Number>,
    exclusive_minimum: Option<&Number>,
    exclusive_maximum: Option<&Number>,
    multiple_of: Option<&Number>,
) -> Result<()> {
    if let Some(min) = minimum {
        if cmp_json_numbers(n, min) == Some(Ordering::Less) {
            return Err(Error::invalid(format!("{at} must be >= {min}")));
        }
    }
    if let Some(max) = maximum {
        if cmp_json_numbers(n, max) == Some(Ordering::Greater) {
            return Err(Error::invalid(format!("{at} must be <= {max}")));
        }
    }
    if let Some(ex_min) = exclusive_minimum {
        if matches!(
            cmp_json_numbers(n, ex_min),
            Some(Ordering::Less | Ordering::Equal)
        ) {
            return Err(Error::invalid(format!("{at} must be > {ex_min}")));
        }
    }
    if let Some(ex_max) = exclusive_maximum {
        if matches!(
            cmp_json_numbers(n, ex_max),
            Some(Ordering::Greater | Ordering::Equal)
        ) {
            return Err(Error::invalid(format!("{at} must be < {ex_max}")));
        }
    }
    if let Some(step) = multiple_of {
        let Some(val) = n.as_f64() else {
            return Err(Error::invalid(format!("{at} must be a finite number")));
        };
        let Some(step_f) = step.as_f64() else {
            return Err(Error::invalid(format!("{at} multiple_of is invalid")));
        };
        let q = val / step_f;
        let nearest = q.round();
        let eps = 1e-9 * q.abs().max(1.0);
        if !q.is_finite() || (q - nearest).abs() > eps {
            return Err(Error::invalid(format!(
                "{at} must be a multiple of {step}"
            )));
        }
    }
    Ok(())
}

fn check(kind: &Kind, value: &mut Value, at: &str) -> Result<()> {
    let bad = |want: &str| Error::invalid(format!("{at} must be {want}"));
    match kind {
        Kind::String {
            min_length,
            max_length,
            pattern,
        } => {
            let s = value.as_str().ok_or_else(|| bad("a string"))?;
            if min_length.is_some() || max_length.is_some() {
                let len = s.chars().count();
                if let Some(min) = min_length {
                    if len < *min {
                        return Err(Error::invalid(format!(
                            "{at} must be at least {min} character(s)"
                        )));
                    }
                }
                if let Some(max) = max_length {
                    if len > *max {
                        return Err(Error::invalid(format!(
                            "{at} must be at most {max} character(s)"
                        )));
                    }
                }
            }
            if let Some(pat) = pattern {
                let re = compile_pattern(pat)?;
                if !re.is_match(s) {
                    return Err(Error::invalid(format!(
                        "{at} must match pattern /{pat}/"
                    )));
                }
            }
            Ok(())
        }
        Kind::Enum { values } => match value.as_str() {
            Some(s) if values.iter().any(|v| v == s) => Ok(()),
            _ => Err(bad(&format!("one of {}", values.join(", ")))),
        },
        Kind::Number {
            minimum,
            maximum,
            exclusive_minimum,
            exclusive_maximum,
            multiple_of,
        } => {
            let n = value.as_number().ok_or_else(|| bad("a number"))?;
            check_numeric_bounds(
                n,
                at,
                minimum.as_ref(),
                maximum.as_ref(),
                exclusive_minimum.as_ref(),
                exclusive_maximum.as_ref(),
                multiple_of.as_ref(),
            )
        }
        Kind::Integer {
            minimum,
            maximum,
            exclusive_minimum,
            exclusive_maximum,
            multiple_of,
        } => {
            let n = value
                .as_number()
                .filter(|n| is_json_integer(n))
                .ok_or_else(|| bad("an integer"))?;
            check_numeric_bounds(
                n,
                at,
                minimum.as_ref(),
                maximum.as_ref(),
                exclusive_minimum.as_ref(),
                exclusive_maximum.as_ref(),
                multiple_of.as_ref(),
            )?;
            // Canonicalize safe whole-number floats (e.g. 1.0 -> 1).
            if !n.is_i64() && !n.is_u64() {
                if let Some(f) = n.as_f64() {
                    if f.abs() <= 9_007_199_254_740_991.0 {
                        *value = Value::Number(Number::from(f as i64));
                    }
                }
            }
            Ok(())
        }
        Kind::Bool => value
            .is_boolean()
            .then_some(())
            .ok_or_else(|| bad("true or false")),
        Kind::Timestamp => {
            let s = value.as_str().ok_or_else(|| bad("an RFC 3339 timestamp"))?;
            *value = Value::String(timefmt::normalize(s)?);
            Ok(())
        }
        Kind::Money => {
            let obj = value
                .as_object()
                .ok_or_else(|| bad("an object with amount and currency_code"))?;
            let amount_ok = obj.get("amount").is_some_and(Value::is_number);
            let code_ok = obj
                .get("currency_code")
                .and_then(Value::as_str)
                .is_some_and(|c| c.len() == 3 && c.chars().all(|ch| ch.is_ascii_uppercase()));
            if amount_ok && code_ok && obj.len() == 2 {
                Ok(())
            } else {
                Err(bad("{\"amount\": <number>, \"currency_code\": \"USD\"}"))
            }
        }
        Kind::Reference { collection } => {
            let s = value.as_str().ok_or_else(|| bad("a resource path"))?;
            if crate::paths::matches_collection_pattern(s, collection) {
                Ok(())
            } else {
                let example = collection
                    .split('/')
                    .map(|seg| format!("{seg}/<id>"))
                    .collect::<Vec<_>>()
                    .join("/");
                Err(bad(&format!("a path like \"{example}\"")))
            }
        }
        Kind::Array {
            of,
            min_items,
            max_items,
            unique_items,
        } => {
            let items = value.as_array_mut().ok_or_else(|| bad("a list"))?;
            if let Some(min) = min_items {
                if items.len() < *min {
                    return Err(Error::invalid(format!(
                        "{at} must have at least {min} item(s)"
                    )));
                }
            }
            if let Some(max) = max_items {
                if items.len() > *max {
                    return Err(Error::invalid(format!(
                        "{at} must have at most {max} item(s)"
                    )));
                }
            }
            for (i, item) in items.iter_mut().enumerate() {
                check(of, item, &format!("{at}[{i}]"))?;
            }
            if *unique_items {
                let mut seen: HashSet<String> = HashSet::with_capacity(items.len());
                for item in items.iter() {
                    if !seen.insert(canonical_json_key(item)) {
                        return Err(Error::invalid(format!(
                            "{at} must not contain duplicate items"
                        )));
                    }
                }
            }
            Ok(())
        }
        Kind::Object { fields } => {
            let obj = value.as_object_mut().ok_or_else(|| bad("an object"))?;
            for key in obj.keys() {
                if !fields.iter().any(|f| f.name == *key) {
                    return Err(Error::invalid(format!("{at} has no field \"{key}\"")));
                }
            }
            for field in fields {
                let field_at = format!("{at}.{}", field.name);
                match obj.get_mut(&field.name) {
                    None | Some(Value::Null) => {
                        if field.required {
                            return Err(Error::invalid(format!("{field_at} is required")));
                        }
                        obj.remove(&field.name);
                    }
                    Some(v) => check(&field.kind, v, &field_at)?,
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
pub(crate) mod test_schemas {
    use super::*;
    use crate::Store;

    fn f(name: &str, kind: Kind, required: bool) -> Field {
        Field {
            required,
            ..Field::new(name, kind)
        }
    }

    fn ref_array(collection: &str) -> Kind {
        Kind::array(Kind::Reference {
            collection: collection.into(),
        })
    }

    pub(crate) fn places() -> Collection {
        Collection {
            name: "places".into(),
            parent: None,
            type_name: "place".into(),
            id_prefix: "pl".into(),
            description: String::new(),
            fields: vec![
                f("display_name", Kind::string(), true),
                f("address", Kind::string(), false),
                f("latitude", Kind::number(), false),
                f("longitude", Kind::number(), false),
            ],
            policy: None,
        }
    }

    pub(crate) fn photos() -> Collection {
        Collection {
            name: "photos".into(),
            parent: None,
            type_name: "photo".into(),
            id_prefix: "ph".into(),
            description: String::new(),
            fields: vec![
                f(
                    "blob",
                    Kind::Reference {
                        collection: "blobs".into(),
                    },
                    true,
                ),
                f("capture_time", Kind::Timestamp, false),
                f("caption", Kind::string(), false),
                f("people", ref_array("users"), false),
                f(
                    "place",
                    Kind::Reference {
                        collection: "places".into(),
                    },
                    false,
                ),
            ],
            policy: None,
        }
    }

    pub(crate) fn events() -> Collection {
        Collection {
            name: "events".into(),
            parent: None,
            type_name: "event".into(),
            id_prefix: "ev".into(),
            description: String::new(),
            fields: vec![
                f("title", Kind::string(), true),
                f("start_time", Kind::Timestamp, true),
                f("end_time", Kind::Timestamp, false),
                f(
                    "place",
                    Kind::Reference {
                        collection: "places".into(),
                    },
                    false,
                ),
                f("attendees", ref_array("users"), false),
            ],
            policy: None,
        }
    }

    pub(crate) fn receipts() -> Collection {
        Collection {
            name: "receipts".into(),
            parent: None,
            type_name: "receipt".into(),
            id_prefix: "rc".into(),
            description: String::new(),
            fields: vec![
                f("merchant", Kind::string(), true),
                f("purchase_time", Kind::Timestamp, true),
                f("total", Kind::Money, true),
                f("tax", Kind::Money, false),
                f("line_item_count", Kind::number(), false),
                f(
                    "attachment",
                    Kind::Reference {
                        collection: "blobs".into(),
                    },
                    false,
                ),
            ],
            policy: None,
        }
    }

    pub(crate) fn transactions() -> Collection {
        Collection {
            name: "transactions".into(),
            parent: None,
            type_name: "transaction".into(),
            id_prefix: "tx".into(),
            description: String::new(),
            fields: vec![
                f("description", Kind::string(), true),
                f("post_time", Kind::Timestamp, true),
                f("amount", Kind::Money, true),
                f("account", Kind::string(), false),
            ],
            policy: None,
        }
    }

    pub(crate) fn tasks() -> Collection {
        Collection {
            name: "tasks".into(),
            parent: None,
            type_name: "task".into(),
            id_prefix: "tk".into(),
            description: String::new(),
            fields: vec![
                f("title", Kind::string(), true),
                f("list", Kind::string(), false),
                f("done", Kind::Bool, false),
                f("due_time", Kind::Timestamp, false),
                f("complete_time", Kind::Timestamp, false),
                f("assignees", ref_array("users"), false),
                f("notes", Kind::string(), false),
            ],
            policy: None,
        }
    }

    pub(crate) fn documents() -> Collection {
        Collection {
            name: "documents".into(),
            parent: None,
            type_name: "document".into(),
            id_prefix: "dc".into(),
            description: String::new(),
            fields: vec![
                f("title", Kind::string(), true),
                f(
                    "blob",
                    Kind::Reference {
                        collection: "blobs".into(),
                    },
                    false,
                ),
                f("kind", Kind::string(), false),
            ],
            policy: None,
        }
    }

    pub(crate) fn by_name(name: &str) -> Collection {
        match name {
            "places" => places(),
            "photos" => photos(),
            "events" => events(),
            "receipts" => receipts(),
            "transactions" => transactions(),
            "tasks" => tasks(),
            "documents" => documents(),
            other => panic!("unknown test schema: {other}"),
        }
    }

    /// Registers the requested test collections on `store` (auto-including
    /// `"places"` first if `"events"` or `"photos"` is requested).
    pub(crate) fn register(store: &Store, names: &[&str]) {
        let mut specs = Vec::new();
        let needs_places = names.iter().any(|n| *n == "events" || *n == "photos");
        if needs_places && store.collection("places").is_err() {
            specs.push(places());
        }
        for &name in names {
            if name == "places" && needs_places {
                continue;
            }
            if store.collection(name).is_err() {
                specs.push(by_name(name));
            }
        }
        if !specs.is_empty() {
            store.register_collections(&specs, "test").unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn receipt(v: Value) -> Result<Map<String, Value>> {
        let mut data = v.as_object().unwrap().clone();
        test_schemas::receipts().validate(&mut data)?;
        Ok(data)
    }

    #[test]
    fn fresh_schema_only_has_users_builtin() {
        let u = users_collection();
        assert_eq!(u.name, "users");
        assert_eq!(u.type_name, "user");
        assert_eq!(u.id_prefix, "us");
        let names: Vec<&str> = u.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            ["email", "email_verified", "display_name", "avatar", "disabled"]
        );
    }

    #[test]
    fn accepts_a_valid_receipt_and_normalizes_time() {
        let data = receipt(json!({
            "merchant": "Costco",
            "purchase_time": "2026-10-09T10:30:00-07:00",
            "total": {"amount": 412.88, "currency_code": "USD"},
            "ext": {"finance": {"category": "Groceries"}}
        }))
        .unwrap();
        assert_eq!(data["purchase_time"], "2026-10-09T17:30:00Z");
    }

    #[test]
    fn rejects_unknown_top_level_fields() {
        let err = receipt(json!({
            "merchant": "Costco",
            "purchase_time": "2026-10-09T17:30:00Z",
            "total": {"amount": 1, "currency_code": "USD"},
            "category": "Groceries"
        }))
        .unwrap_err();
        assert!(err.to_string().contains("ext.<app>"));
    }

    #[test]
    fn requires_required_fields() {
        assert!(receipt(json!({"merchant": "Costco"})).is_err());
    }

    #[test]
    fn checks_money_and_references() {
        assert!(receipt(json!({
            "merchant": "Costco",
            "purchase_time": "2026-10-09T17:30:00Z",
            "total": {"amount": "412.88", "currency_code": "USD"}
        }))
        .is_err());
        let mut photo = json!({"blob": "blobs/b1", "people": ["users/june", "receipts/x"]})
            .as_object()
            .unwrap()
            .clone();
        assert!(test_schemas::photos().validate(&mut photo).is_err());
    }

    #[test]
    fn owners() {
        validate_owner("household").unwrap();
        validate_owner("users/june").unwrap();
        validate_owner("superusers/alex").unwrap();
        validate_owner("groups/household").unwrap();
        validate_owner("apps/invoice-bot").unwrap();
        assert!(validate_owner("june").is_err());
        assert!(validate_owner("unknown/foo").is_err());
        assert!(owners_match("household", "users/alex", &["groups/household".into()]));
        assert!(owners_match("users/alex", "users/alex", &[]));
        assert!(!owners_match("users/sam", "users/alex", &["groups/household".into()]));
    }

    #[test]
    fn validate_collection_spec_rejects_reserved_names() {
        for &reserved in RESERVED_COLLECTION_NAMES {
            let spec = Collection {
                name: reserved.into(),
                parent: None,
                type_name: "item".into(),
                id_prefix: "it".into(),
                description: String::new(),
                fields: vec![],
                policy: None,
            };
            assert!(
                matches!(validate_collection_spec(&spec), Err(Error::InvalidArgument(_))),
                "reserved name {reserved} should be rejected"
            );
        }
        for &service in crate::auth::SERVICE_SCOPES {
            assert!(
                matches!(validate_collection_name(service), Err(Error::InvalidArgument(_))),
                "service scope {service} must be rejected by validate_collection_name"
            );
            let spec = Collection {
                name: service.into(),
                parent: None,
                type_name: "item".into(),
                id_prefix: "it".into(),
                description: String::new(),
                fields: vec![],
                policy: None,
            };
            assert!(
                matches!(validate_collection_spec(&spec), Err(Error::InvalidArgument(_))),
                "service scope {service} must be rejected by validate_collection_spec"
            );
            assert!(
                !is_valid_collection_ref(service),
                "service scope {service} must not be a valid collection ref"
            );
        }
        assert!(is_valid_collection_ref("users"));
        assert!(is_valid_collection_ref("recipes"));
        assert!(is_valid_collection_ref("work-items"));
        assert!(is_valid_collection_ref("projects/tasks"));
        assert!(is_valid_collection_ref("users/notes"));
        assert!(!is_valid_collection_ref("users/devices"));
        assert!(!is_valid_collection_ref("users/passkeys"));
        assert!(!is_valid_collection_ref("projects/revisions"));
        assert!(!is_valid_collection_ref("projects/grants"));
        assert!(!is_valid_collection_ref("blobs"));
        assert!(!is_valid_collection_ref("apps"));
        assert!(!is_valid_collection_ref("workers"));
        assert!(!is_valid_collection_ref("schema"));
        for unreserved in [
            "people",
            "invites",
            "shares",
            "sandboxes",
            "examples",
            "bindings",
            "oauth",
            "registry",
            "app-approvals",
            "agent-tasks",
            "permissions",
            "sources",
            "pipelines",
            "ingest",
        ] {
            assert!(
                validate_collection_name(unreserved).is_ok(),
                "{unreserved} should no longer be reserved"
            );
            assert!(
                is_valid_collection_ref(unreserved),
                "{unreserved} should be a valid collection ref"
            );
        }
    }

    #[test]
    fn validate_collection_spec_rejects_reserved_reference_targets_and_unknown_json_fields() {
        for bad_target in ["apps", "auth", "schema", "hooks", "workers", "Bad"] {
            let spec = Collection {
                name: "notes".into(),
                parent: None,
                type_name: "note".into(),
                id_prefix: "nt".into(),
                description: String::new(),
                fields: vec![Field::new(
                    "target",
                    Kind::Reference {
                        collection: bad_target.into(),
                    },
                )],
                policy: None,
            };
            assert!(
                matches!(validate_collection_spec(&spec), Err(Error::InvalidArgument(_))),
                "reference target {bad_target} should be rejected"
            );
        }

        for good_target in ["users", "blobs", "people", "recipes", "projects/tasks", "users/work-items"] {
            let spec = Collection {
                name: "notes".into(),
                parent: None,
                type_name: "note".into(),
                id_prefix: "nt".into(),
                description: String::new(),
                fields: vec![Field::new(
                    "target",
                    Kind::Reference {
                        collection: good_target.into(),
                    },
                )],
                policy: None,
            };
            validate_collection_spec(&spec).unwrap_or_else(|e| {
                panic!("reference target {good_target} should be accepted, got {e}")
            });
        }

        // Unknown top-level key (e.g. typo "feilds") is rejected by deny_unknown_fields.
        let typo = serde_json::from_value::<Collection>(json!({
            "name": "notes",
            "feilds": [{"name": "body", "kind": "string"}]
        }));
        assert!(typo.is_err(), "unknown top-level key on Collection must fail deserialization");
    }

    #[test]
    fn validate_collection_spec_checks_identifier_prefix_and_fields() {
        // Invalid collection names
        for bad in [
            "",
            "Recipes",
            "1recipes",
            "-recipes",
            "my-recipes-",
            "my--recipes",
            "/recipes",
            "recipes/",
            &"a".repeat(49),
        ] {
            let spec = Collection {
                name: bad.into(),
                parent: None,
                type_name: "item".into(),
                id_prefix: "it".into(),
                description: String::new(),
                fields: vec![],
                policy: None,
            };
            assert!(
                validate_collection_spec(&spec).is_err(),
                "bad name {bad:?} should be rejected"
            );
        }

        // Kebab-case and nested collection normalization
        let kebab = normalize_collection_spec(&Collection {
            name: "work-items".into(),
            parent: Some("projects".into()),
            type_name: "work-item".into(),
            id_prefix: String::new(),
            description: String::new(),
            fields: vec![],
            policy: None,
        })
        .unwrap();
        assert_eq!(kebab.name, "projects/work-items");
        assert_eq!(kebab.parent.as_deref(), Some("projects"));
        assert_eq!(kebab.segment(), "work-items");
        assert_eq!(kebab.id_prefix, "wo");

        let from_qualified = normalize_collection_spec(&Collection {
            name: "users/user-events".into(),
            parent: None,
            type_name: String::new(),
            id_prefix: String::new(),
            description: String::new(),
            fields: vec![],
            policy: None,
        })
        .unwrap();
        assert_eq!(from_qualified.name, "users/user-events");
        assert_eq!(from_qualified.parent.as_deref(), Some("users"));
        assert_eq!(from_qualified.type_name, "user-events");
        assert_eq!(from_qualified.id_prefix, "us");

        // Mismatched parent/name rejected
        assert!(validate_collection_spec(&Collection {
            name: "other/tasks".into(),
            parent: Some("projects".into()),
            type_name: "task".into(),
            id_prefix: "tk".into(),
            description: String::new(),
            fields: vec![],
            policy: None,
        })
        .is_err());

        // id_prefix derivation edge cases
        assert_eq!(derive_id_prefix("recipes"), "re");
        assert_eq!(derive_id_prefix("projects/work-items"), "wo");
        assert_eq!(derive_id_prefix("a1_items"), "ai");
        assert_eq!(derive_id_prefix("a_b"), "ab");
        assert_eq!(derive_id_prefix("x"), "xx");
        assert_eq!(derive_id_prefix("x1"), "xx");

        let normalized = normalize_collection_spec(&Collection {
            name: "a1_items".into(),
            parent: None,
            type_name: String::new(),
            id_prefix: String::new(),
            description: String::new(),
            fields: vec![],
            policy: None,
        })
        .unwrap();
        assert_eq!(normalized.id_prefix, "ai");
        assert_eq!(normalized.type_name, "a1_items");
        assert!(ids::validate(&ids::generate(&normalized.id_prefix)).is_ok());

        // Invalid explicit id_prefix
        for bad_prefix in ["1a", "R1", "abc", "a", "a_"] {
            let spec = Collection {
                name: "recipes".into(),
                parent: None,
                type_name: "recipe".into(),
                id_prefix: bad_prefix.into(),
                description: String::new(),
                fields: vec![],
                policy: None,
            };
            assert!(
                validate_collection_spec(&spec).is_err(),
                "bad prefix {bad_prefix:?} should be rejected"
            );
        }

        // Reserved top-level field names
        for &reserved in RESERVED_FIELD_NAMES {
            let spec = Collection {
                name: "recipes".into(),
                parent: None,
                type_name: "recipe".into(),
                id_prefix: "rp".into(),
                description: String::new(),
                fields: vec![Field::new(reserved, Kind::string())],
                policy: None,
            };
            assert!(
                validate_collection_spec(&spec).is_err(),
                "reserved field {reserved} should be rejected"
            );
        }

        // Duplicate top-level fields
        let dup_top = Collection {
            name: "recipes".into(),
            parent: None,
            type_name: "recipe".into(),
            id_prefix: "rp".into(),
            description: String::new(),
            fields: vec![
                Field {
                    required: true,
                    ..Field::new("title", Kind::string())
                },
                Field::new("title", Kind::string()),
            ],
            policy: None,
        };
        assert!(validate_collection_spec(&dup_top).is_err());

        // Duplicate nested fields
        let dup_nested = Collection {
            name: "recipes".into(),
            parent: None,
            type_name: "recipe".into(),
            id_prefix: "rp".into(),
            description: String::new(),
            fields: vec![Field::new(
                "meta",
                Kind::Object {
                    fields: vec![
                        Field::new("note", Kind::string()),
                        Field::new("note", Kind::number()),
                    ],
                },
            )],
            policy: None,
        };
        assert!(validate_collection_spec(&dup_nested).is_err());

        // Empty enum & empty object rejected
        let empty_enum = Collection {
            name: "recipes".into(),
            parent: None,
            type_name: "recipe".into(),
            id_prefix: "rp".into(),
            description: String::new(),
            fields: vec![Field::new("meal", Kind::Enum { values: vec![] })],
            policy: None,
        };
        assert!(validate_collection_spec(&empty_enum).is_err());

        let empty_obj = Collection {
            name: "recipes".into(),
            parent: None,
            type_name: "recipe".into(),
            id_prefix: "rp".into(),
            description: String::new(),
            fields: vec![Field::new("meta", Kind::Object { fields: vec![] })],
            policy: None,
        };
        assert!(validate_collection_spec(&empty_obj).is_err());
    }

    #[test]
    fn validates_and_normalizes_nested_objects_and_arrays() {
        let spec: Collection = serde_json::from_value(json!({
            "name": "recipes",
            "type_name": "recipe",
            "description": "Family recipes",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {
                    "name": "meta",
                    "kind": "object",
                    "required": true,
                    "fields": [
                        {"name": "cooked_time", "kind": "timestamp", "required": true},
                        {"name": "cost", "kind": "money"},
                        {"name": "chef", "kind": "reference", "collection": "users"},
                        {"name": "notes", "kind": "string"}
                    ]
                },
                {
                    "name": "ingredients",
                    "kind": "array",
                    "of": {
                        "kind": "object",
                        "fields": [
                            {"name": "item", "kind": "string", "required": true},
                            {"name": "quantity", "kind": "string"}
                        ]
                    }
                }
            ]
        }))
        .unwrap();
        let spec = normalize_collection_spec(&spec).unwrap();
        assert_eq!(spec.id_prefix, "re");
        assert_eq!(reference_targets(&spec), vec!["users"]);

        let mut data = json!({
            "title": "Chili",
            "meta": {
                "cooked_time": "2026-10-09T10:30:00-07:00",
                "cost": {"amount": 18.5, "currency_code": "USD"},
                "chef": "users/june",
                "notes": null
            },
            "ingredients": [
                {"item": "beans", "quantity": "2 cans"},
                {"item": "salt", "quantity": null}
            ]
        })
        .as_object()
        .unwrap()
        .clone();
        spec.validate(&mut data).unwrap();
        assert_eq!(data["meta"]["cooked_time"], "2026-10-09T17:30:00Z");
        assert!(data["meta"].get("notes").is_none());
        assert!(data["ingredients"][1].get("quantity").is_none());

        // Rejects unknown nested field
        let mut unknown = json!({
            "title": "Chili",
            "meta": {"cooked_time": "2026-10-09T17:30:00Z", "extra": 1}
        })
        .as_object()
        .unwrap()
        .clone();
        assert!(spec.validate(&mut unknown).is_err());

        // Rejects missing required nested field
        let mut missing_req = json!({
            "title": "Chili",
            "meta": {"notes": "spicy"}
        })
        .as_object()
        .unwrap()
        .clone();
        assert!(spec.validate(&mut missing_req).is_err());

        // Rejects invalid nested money
        let mut bad_money = json!({
            "title": "Chili",
            "meta": {
                "cooked_time": "2026-10-09T17:30:00Z",
                "cost": {"amount": 18.5, "currency_code": "usd"}
            }
        })
        .as_object()
        .unwrap()
        .clone();
        assert!(spec.validate(&mut bad_money).is_err());

        // Rejects missing required field inside array of objects
        let mut bad_arr = json!({
            "title": "Chili",
            "meta": {"cooked_time": "2026-10-09T17:30:00Z"},
            "ingredients": [{"quantity": "1 cup"}]
        })
        .as_object()
        .unwrap()
        .clone();
        assert!(spec.validate(&mut bad_arr).is_err());
    }

    #[test]
    fn defaults_and_default_now_registration_and_application() {
        let spec: Collection = serde_json::from_value(json!({
            "name": "bookmarks",
            "type_name": "bookmark",
            "fields": [
                {"name": "url", "kind": "string", "required": true},
                {"name": "status", "kind": "enum", "values": ["pending", "ready", "failed"], "default": "pending", "required": true},
                {"name": "archived", "kind": "bool", "default": false},
                {"name": "retry_count", "kind": "integer", "minimum": 0, "default": 0},
                {"name": "written_at", "kind": "string", "default_now": true},
                {"name": "saved_time", "kind": "timestamp", "default_now": true},
                {
                    "name": "meta",
                    "kind": "object",
                    "fields": [
                        {"name": "source", "kind": "string", "default": "web"},
                        {"name": "captured_at", "kind": "timestamp", "default_now": true}
                    ]
                }
            ]
        }))
        .unwrap();
        let spec = normalize_collection_spec(&spec).unwrap();

        // Applies defaults for omitted and null keys, preserves explicit falsy values.
        let mut data = json!({
            "url": "https://example.com",
            "status": null,
            "archived": true,
            "retry_count": 0,
            "meta": {}
        })
        .as_object()
        .unwrap()
        .clone();
        spec.apply_defaults_at(&mut data, "2026-12-25T10:00:00Z");
        spec.validate(&mut data).unwrap();
        assert_eq!(data["status"], "pending");
        assert_eq!(data["archived"], true);
        assert_eq!(data["retry_count"], 0);
        assert_eq!(data["written_at"], "2026-12-25T10:00:00Z");
        assert_eq!(data["saved_time"], "2026-12-25T10:00:00Z");
        assert_eq!(data["meta"]["source"], "web");
        assert_eq!(data["meta"]["captured_at"], "2026-12-25T10:00:00Z");

        // Explicit values are not overwritten by defaults.
        let mut explicit = json!({
            "url": "https://example.com",
            "status": "ready",
            "archived": false,
            "written_at": "2025-01-01T00:00:00Z",
            "saved_time": "2025-01-01T00:00:00Z"
        })
        .as_object()
        .unwrap()
        .clone();
        spec.apply_defaults_at(&mut explicit, "2026-12-25T10:00:00Z");
        spec.validate(&mut explicit).unwrap();
        assert_eq!(explicit["status"], "ready");
        assert_eq!(explicit["archived"], false);
        assert_eq!(explicit["written_at"], "2025-01-01T00:00:00Z");
        assert_eq!(explicit["saved_time"], "2025-01-01T00:00:00Z");

        // Invalid defaults rejected at schema registration time.
        for bad_field in [
            // Enum default not in values
            json!({"name": "s", "kind": "enum", "values": ["a", "b"], "default": "c"}),
            // Integer default is float
            json!({"name": "n", "kind": "integer", "default": 1.5}),
            // Numeric default violates minimum
            json!({"name": "n", "kind": "integer", "minimum": 1, "default": 0}),
            // String default violates pattern
            json!({"name": "s", "kind": "string", "pattern": "^[0-9]{4}$", "default": "abcd"}),
            // Both default and default_now
            json!({"name": "s", "kind": "string", "default": "x", "default_now": true}),
            // default_now on non-string/non-timestamp
            json!({"name": "n", "kind": "integer", "default_now": true}),
            json!({"name": "b", "kind": "bool", "default_now": true}),
            json!({"name": "e", "kind": "enum", "values": ["a"], "default_now": true}),
            // default_now incompatible with max_length
            json!({"name": "s", "kind": "string", "max_length": 5, "default_now": true}),
        ] {
            let bad: Collection = serde_json::from_value(json!({
                "name": "bad_defaults",
                "fields": [bad_field]
            }))
            .unwrap();
            assert!(
                validate_collection_spec(&bad).is_err(),
                "expected schema error for {bad_field}"
            );
        }
    }

    #[test]
    fn field_constraints_integer_bounds_unicode_regex_and_arrays() {
        let spec: Collection = serde_json::from_value(json!({
            "name": "items",
            "type_name": "item",
            "fields": [
                {"name": "interval_count", "kind": "integer", "minimum": 1, "maximum": 90},
                {"name": "amount", "kind": "number", "exclusive_minimum": 0, "exclusive_maximum": 1000, "multiple_of": 0.1},
                {"name": "last_four", "kind": "string", "min_length": 4, "max_length": 4, "pattern": "^[0-9]{4}$"},
                {"name": "day_key", "kind": "string", "pattern": "^\\d{4}-\\d{2}-\\d{2}$"},
                {"name": "url", "kind": "string", "pattern": "^https?://"},
                {"name": "emoji_bio", "kind": "string", "min_length": 2, "max_length": 3},
                {
                    "name": "tags",
                    "kind": "array",
                    "of": {"kind": "string", "min_length": 2, "max_length": 16},
                    "min_items": 1,
                    "max_items": 3,
                    "unique_items": true
                },
                {
                    "name": "scores",
                    "kind": "array",
                    "of": {"kind": "number"},
                    "unique_items": true
                }
            ]
        }))
        .unwrap();
        let spec = normalize_collection_spec(&spec).unwrap();

        // Optional fields omitted or null skip all constraints.
        let mut empty = json!({"interval_count": null, "last_four": null, "tags": null})
            .as_object()
            .unwrap()
            .clone();
        spec.validate(&mut empty).unwrap();
        assert!(empty.is_empty());

        // Valid payload (including Unicode scalar length: "🎉👍" has 2 chars, 8 UTF-8 bytes;
        // 1.0 integer canonicalizes to 1; 0.3 is multiple of 0.1).
        let mut good = json!({
            "interval_count": 1.0,
            "amount": 0.3,
            "last_four": "4242",
            "day_key": "2026-12-25",
            "url": "https://example.com/a/b",
            "emoji_bio": "🎉👍",
            "tags": ["home", "urgent"],
            "scores": [1, 2.5]
        })
        .as_object()
        .unwrap()
        .clone();
        spec.validate(&mut good).unwrap();
        assert_eq!(good["interval_count"], json!(1));

        // Reject invalid payloads across every constraint.
        for bad_payload in [
            json!({"interval_count": 1.5}),
            json!({"interval_count": 0}),
            json!({"interval_count": 91}),
            json!({"interval_count": "1"}),
            json!({"amount": 0}),
            json!({"amount": 1000}),
            json!({"amount": 0.35}),
            json!({"last_four": "123"}),
            json!({"last_four": "12345"}),
            json!({"last_four": "abcd"}),
            json!({"day_key": "2026-1-5"}),
            json!({"url": "ftp://example.com"}),
            json!({"emoji_bio": "🎉"}),          // 1 char < min_length 2
            json!({"emoji_bio": "🎉👍🔥✨"}),    // 4 chars > max_length 3
            json!({"tags": []}),                 // < min_items 1
            json!({"tags": ["aa", "bb", "cc", "dd"]}), // > max_items 3
            json!({"tags": ["a"]}),              // element violates min_length 2
            json!({"tags": ["aa", "aa"]}),       // duplicate item
            json!({"scores": [1, 1.0]}),         // numeric duplicate
        ] {
            let mut m = bad_payload.as_object().unwrap().clone();
            assert!(
                spec.validate(&mut m).is_err(),
                "expected validation failure for {bad_payload}"
            );
        }

        // Invalid regex and contradictory bounds fail at schema registration time.
        for bad_field in [
            json!({"name": "p", "kind": "string", "pattern": "[unclosed"}),
            json!({"name": "s", "kind": "string", "min_length": 5, "max_length": 3}),
            json!({"name": "n", "kind": "number", "minimum": 10, "maximum": 5}),
            json!({"name": "n", "kind": "number", "minimum": 5, "exclusive_maximum": 5}),
            json!({"name": "n", "kind": "number", "exclusive_minimum": 5, "maximum": 5}),
            json!({"name": "n", "kind": "number", "exclusive_minimum": 5, "exclusive_maximum": 5}),
            json!({"name": "n", "kind": "number", "multiple_of": 0}),
            json!({"name": "n", "kind": "number", "multiple_of": -2}),
            json!({"name": "a", "kind": "array", "of": {"kind": "string"}, "min_items": 3, "max_items": 1}),
        ] {
            let bad: Collection = serde_json::from_value(json!({
                "name": "bad_constraints",
                "fields": [bad_field]
            }))
            .unwrap();
            assert!(
                validate_collection_spec(&bad).is_err(),
                "expected schema registration error for {bad_field}"
            );
        }

        // Mismatched constraint keys on wrong kind are rejected at deserialization.
        for mismatched in [
            json!({"name": "n", "kind": "number", "min_length": 2}),
            json!({"name": "s", "kind": "string", "minimum": 1}),
            json!({"name": "b", "kind": "bool", "min_items": 1}),
        ] {
            let parsed = serde_json::from_value::<Collection>(json!({
                "name": "mismatched",
                "fields": [mismatched]
            }));
            assert!(
                parsed.is_err(),
                "expected deserialization error for mismatched constraint {mismatched}"
            );
        }

        // Backwards-compatible serialization omits empty constraint keys.
        let minimal: Collection = serde_json::from_value(json!({
            "name": "simple",
            "fields": [{"name": "title", "kind": "string"}]
        }))
        .unwrap();
        let ser = serde_json::to_value(&minimal.fields[0]).unwrap();
        assert_eq!(ser["kind"], "string");
        assert!(ser.get("min_length").is_none());
        assert!(ser.get("default").is_none());
        assert!(ser.get("default_now").is_none());
        assert!(ser.get("immutable").is_none());
    }

    #[test]
    fn immutable_field_update_semantics() {
        let spec: Collection = serde_json::from_value(json!({
            "name": "bookmarks",
            "type_name": "bookmark",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "visibility", "kind": "enum", "values": ["household", "private"], "default": "private", "immutable": true},
                {"name": "day_key", "kind": "string", "pattern": "^\\d{4}-\\d{2}-\\d{2}$", "immutable": true},
                {"name": "recorded_at", "kind": "timestamp", "immutable": true},
                {
                    "name": "meta",
                    "kind": "object",
                    "fields": [
                        {"name": "origin", "kind": "string", "immutable": true},
                        {"name": "note", "kind": "string"}
                    ]
                }
            ]
        }))
        .unwrap();
        let spec = normalize_collection_spec(&spec).unwrap();

        let existing = json!({
            "title": "Docs",
            "visibility": "private",
            "recorded_at": "2026-10-09T17:30:00Z",
            "meta": {"origin": "import", "note": "v1"}
        })
        .as_object()
        .unwrap()
        .clone();

        // Same-value echo (including equivalent timestamp offset) + write-once on unset day_key -> OK.
        let mut ok_update = json!({
            "title": "Docs v2",
            "visibility": "private",
            "day_key": "2026-12-25",
            "recorded_at": "2026-10-09T10:30:00-07:00",
            "meta": {"origin": "import", "note": "v2"}
        })
        .as_object()
        .unwrap()
        .clone();
        spec.validate_update(&existing, &mut ok_update).unwrap();

        // Changing immutable top-level field -> rejected.
        let mut changed = existing.clone();
        changed.insert("visibility".into(), json!("household"));
        let err = spec.validate_update(&existing, &mut changed).unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)));
        assert!(err.to_string().contains("bookmark.visibility is immutable"));

        // Clearing immutable top-level field -> rejected.
        let mut cleared = existing.clone();
        cleared.remove("visibility");
        let err = spec.validate_update(&existing, &mut cleared).unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)));
        assert!(err.to_string().contains("bookmark.visibility is immutable"));

        // Changing immutable nested field -> rejected.
        let mut nested_changed = existing.clone();
        nested_changed["meta"]["origin"] = json!("manual");
        let err = spec
            .validate_update(&existing, &mut nested_changed)
            .unwrap_err();
        assert!(err.to_string().contains("bookmark.meta.origin is immutable"));

        // Clearing parent object containing set immutable nested field -> rejected.
        let mut parent_cleared = existing.clone();
        parent_cleared.remove("meta");
        let err = spec
            .validate_update(&existing, &mut parent_cleared)
            .unwrap_err();
        assert!(err.to_string().contains("bookmark.meta.origin is immutable"));
    }
}

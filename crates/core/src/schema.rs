//! Dynamic collection schemas and the sole built-in record collection (`users`).
//!
//! Each collection holds one schema. A record's top level may only hold that
//! collection's fields; anything app-specific goes under `ext.<app namespace>`.
//! Custom collections are persisted in SQLite (`collections` table) and
//! registered dynamically via [`crate::Store::register_collection`].

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Kind {
    String,
    /// A string limited to a fixed set of values.
    Enum {
        values: Vec<String>,
    },
    Number,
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
    },
    /// A nested structured object with its own typed fields.
    Object {
        fields: Vec<Field>,
    },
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
                name: "email".into(),
                kind: Kind::String,
                required: false,
                description: "Unique case-insensitive email address".into(),
                searchable: None,
            },
            Field {
                name: "email_verified".into(),
                kind: Kind::Bool,
                required: false,
                description: "Whether the user's email address has been verified".into(),
                searchable: None,
            },
            Field {
                name: "display_name".into(),
                kind: Kind::String,
                required: true,
                description: "Display name".into(),
                searchable: None,
            },
            Field {
                name: "avatar".into(),
                kind: Kind::String,
                required: false,
                description: "Avatar URL or blobs/{id} reference".into(),
                searchable: None,
            },
            Field {
                name: "disabled".into(),
                kind: Kind::Bool,
                required: false,
                description: "When true, the user cannot sign in and active sessions are invalid"
                    .into(),
                searchable: None,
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
        Kind::String | Kind::Number | Kind::Bool | Kind::Timestamp | Kind::Money => Ok(()),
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
        Kind::Array { of } => validate_kind(of, at, depth + 1),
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
            Kind::Array { of } => walk_kind(of, out),
            Kind::Object { fields } => {
                for f in fields {
                    walk_kind(&f.kind, out);
                }
            }
            Kind::String
            | Kind::Enum { .. }
            | Kind::Number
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

    /// Checks a record's fields and normalizes timestamps in place.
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
}

fn check(kind: &Kind, value: &mut Value, at: &str) -> Result<()> {
    let bad = |want: &str| Error::invalid(format!("{at} must be {want}"));
    match kind {
        Kind::String => value
            .is_string()
            .then_some(())
            .ok_or_else(|| bad("a string")),
        Kind::Enum { values } => match value.as_str() {
            Some(s) if values.iter().any(|v| v == s) => Ok(()),
            _ => Err(bad(&format!("one of {}", values.join(", ")))),
        },
        Kind::Number => value
            .is_number()
            .then_some(())
            .ok_or_else(|| bad("a number")),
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
        Kind::Array { of } => {
            let items = value.as_array_mut().ok_or_else(|| bad("a list"))?;
            for (i, item) in items.iter_mut().enumerate() {
                check(of, item, &format!("{at}[{i}]"))?;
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
            name: name.into(),
            kind,
            required,
            description: String::new(),
            searchable: None,
        }
    }

    fn ref_array(collection: &str) -> Kind {
        Kind::Array {
            of: Box::new(Kind::Reference {
                collection: collection.into(),
            }),
        }
    }

    pub(crate) fn places() -> Collection {
        Collection {
            name: "places".into(),
            parent: None,
            type_name: "place".into(),
            id_prefix: "pl".into(),
            description: String::new(),
            fields: vec![
                f("display_name", Kind::String, true),
                f("address", Kind::String, false),
                f("latitude", Kind::Number, false),
                f("longitude", Kind::Number, false),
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
                f("caption", Kind::String, false),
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
                f("title", Kind::String, true),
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
                f("merchant", Kind::String, true),
                f("purchase_time", Kind::Timestamp, true),
                f("total", Kind::Money, true),
                f("tax", Kind::Money, false),
                f("line_item_count", Kind::Number, false),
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
                f("description", Kind::String, true),
                f("post_time", Kind::Timestamp, true),
                f("amount", Kind::Money, true),
                f("account", Kind::String, false),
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
                f("title", Kind::String, true),
                f("list", Kind::String, false),
                f("done", Kind::Bool, false),
                f("due_time", Kind::Timestamp, false),
                f("complete_time", Kind::Timestamp, false),
                f("assignees", ref_array("users"), false),
                f("notes", Kind::String, false),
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
                f("title", Kind::String, true),
                f(
                    "blob",
                    Kind::Reference {
                        collection: "blobs".into(),
                    },
                    false,
                ),
                f("kind", Kind::String, false),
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
                fields: vec![Field {
                    name: "target".into(),
                    kind: Kind::Reference {
                        collection: bad_target.into(),
                    },
                    required: false,
                    description: String::new(),
                    searchable: None,
                }],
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
                fields: vec![Field {
                    name: "target".into(),
                    kind: Kind::Reference {
                        collection: good_target.into(),
                    },
                    required: false,
                    description: String::new(),
                    searchable: None,
                }],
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
                fields: vec![Field {
                    name: reserved.into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
                    searchable: None,
                }],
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
                    name: "title".into(),
                    kind: Kind::String,
                    required: true,
                    description: String::new(),
                    searchable: None,
                },
                Field {
                    name: "title".into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
                    searchable: None,
                },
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
            fields: vec![Field {
                name: "meta".into(),
                kind: Kind::Object {
                    fields: vec![
                        Field {
                            name: "note".into(),
                            kind: Kind::String,
                            required: false,
                            description: String::new(),
                            searchable: None,
                        },
                        Field {
                            name: "note".into(),
                            kind: Kind::Number,
                            required: false,
                            description: String::new(),
                            searchable: None,
                        },
                    ],
                },
                required: false,
                description: String::new(),
                searchable: None,
            }],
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
            fields: vec![Field {
                name: "meal".into(),
                kind: Kind::Enum { values: vec![] },
                required: false,
                description: String::new(),
                searchable: None,
            }],
            policy: None,
        };
        assert!(validate_collection_spec(&empty_enum).is_err());

        let empty_obj = Collection {
            name: "recipes".into(),
            parent: None,
            type_name: "recipe".into(),
            id_prefix: "rp".into(),
            description: String::new(),
            fields: vec![Field {
                name: "meta".into(),
                kind: Kind::Object { fields: vec![] },
                required: false,
                description: String::new(),
                searchable: None,
            }],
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
}

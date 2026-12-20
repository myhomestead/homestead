//! Dynamic collection schemas and the sole built-in record collection (`people`).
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

/// System/API route prefixes that cannot be registered as custom collections.
pub const RESERVED_COLLECTION_NAMES: &[&str] = &[
    "people",
    "users",
    "superusers",
    "auth",
    "blobs",
    "apps",
    "invites",
    "sessions",
    "shares",
    "proposals",
    "operations",
    "links",
    "sandboxes",
    "schema",
    "backups",
    "changes",
    "types",
    "examples",
    "bindings",
    "homestead",
    "oauth",
    "registry",
    "auth-events",
    "access-log",
    "app-approvals",
    "agent-connections",
    "oauth-requests",
    "agent-tasks",
    "ai",
    "groups",
    "grants",
    "permissions",
    "sources",
    "pipelines",
    "ingest",
];

/// Top-level record envelope keys managed by `Store` / `Resource::to_json`.
pub const RESERVED_FIELD_NAMES: &[&str] = &[
    "path",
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
    /// A resource path into the named collection, such as `people/june`.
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
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Collection {
    /// Plural collection identifier used in paths, such as `recipes`.
    pub name: String,
    /// Singular type name, such as `recipe`. Defaults to `name` when omitted.
    #[serde(default)]
    pub type_name: String,
    /// Two-letter prefix for generated IDs (derived from `name` if empty).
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

/// Built-in Homebase Auth v2 `users` collection (`users/{id}`).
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
        type_name: "user".into(),
        id_prefix: "us".into(),
        description: "Application user accounts".into(),
        fields: vec![
            Field {
                name: "email".into(),
                kind: Kind::String,
                required: false,
                description: "Unique case-insensitive email address".into(),
            },
            Field {
                name: "email_verified".into(),
                kind: Kind::Bool,
                required: false,
                description: "Whether the user's email address has been verified".into(),
            },
            Field {
                name: "display_name".into(),
                kind: Kind::String,
                required: true,
                description: "Display name".into(),
            },
            Field {
                name: "avatar".into(),
                kind: Kind::String,
                required: false,
                description: "Avatar URL or blobs/{id} reference".into(),
            },
            Field {
                name: "disabled".into(),
                kind: Kind::Bool,
                required: false,
                description: "When true, the user cannot sign in and active sessions are invalid"
                    .into(),
            },
        ],
        policy: Some(crate::policy::CollectionPolicy {
            default_posture: Some(crate::policy::DefaultPosture::OwnerAndGrants),
            read: Some(crate::policy::VerbPolicy {
                allow: Some("actor.path == record.path || actor.is_superuser".into()),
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

/// The Homestead household profile collection (identity, roles, passkeys,
/// invites, and sharing).
pub fn people_collection() -> Collection {
    Collection {
        name: "people".into(),
        type_name: "person".into(),
        id_prefix: "pe".into(),
        description: "Household members and guests".into(),
        fields: vec![
            Field {
                name: "display_name".into(),
                kind: Kind::String,
                required: true,
                description: String::new(),
            },
            Field {
                name: "role".into(),
                kind: Kind::Enum {
                    values: vec!["admin".into(), "member".into(), "guest".into()],
                },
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
        policy: Some(crate::policy::CollectionPolicy {
            default_posture: None,
            read: None,
            create: None,
            update: None,
            delete: None,
            fields: std::collections::BTreeMap::from([
                (
                    "email".into(),
                    crate::policy::FieldPolicy {
                        read: Some(
                            "in_group(actor, \"groups/household\") || record.path == actor.user"
                                .into(),
                        ),
                        write: None,
                        require_proposal: None,
                    },
                ),
                (
                    "phone".into(),
                    crate::policy::FieldPolicy {
                        read: Some(
                            "in_group(actor, \"groups/household\") || record.path == actor.user"
                                .into(),
                        ),
                        write: None,
                        require_proposal: None,
                    },
                ),
                (
                    "role".into(),
                    crate::policy::FieldPolicy {
                        read: Some(
                            "in_group(actor, \"groups/household\") || record.path == actor.user"
                                .into(),
                        ),
                        write: None,
                        require_proposal: None,
                    },
                ),
            ]),
        }),
    }
}

/// Checks AEP-122 snake_case identifier syntax: 1..=48 lowercase ASCII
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

/// Validates a custom collection name (AEP-122 syntax and not reserved).
pub fn validate_collection_name(name: &str) -> Result<()> {
    if RESERVED_COLLECTION_NAMES.contains(&name) {
        return Err(Error::invalid(format!(
            "collection name \"{name}\" is reserved"
        )));
    }
    if !is_identifier(name) {
        return Err(Error::invalid(format!(
            "collection name \"{name}\" must be 1-{MAX_IDENT_LEN} lowercase letters, digits, or underscores starting with a letter"
        )));
    }
    Ok(())
}

/// True if `name` is a valid record collection name for scopes or triggers:
/// either built-in `"people"` or a valid non-reserved custom collection name.
pub fn is_valid_collection_ref(name: &str) -> bool {
    name == "people" || validate_collection_name(name).is_ok()
}

/// Derives a valid 2-letter lowercase ASCII `id_prefix` from a collection name.
pub fn derive_id_prefix(name: &str) -> String {
    let mut letters: String = name
        .chars()
        .filter(|c| c.is_ascii_lowercase())
        .take(2)
        .collect();
    while letters.len() < 2 {
        letters.push('x');
    }
    letters
}

/// Validates a custom collection specification before registration or update.
pub fn validate_collection_spec(spec: &Collection) -> Result<()> {
    validate_collection_name(&spec.name)?;
    if !spec.type_name.is_empty() && !is_identifier(&spec.type_name) {
        return Err(Error::invalid(format!(
            "type_name \"{}\" must be 1-{MAX_IDENT_LEN} lowercase letters, digits, or underscores starting with a letter",
            spec.type_name
        )));
    }
    if !spec.id_prefix.is_empty()
        && !(spec.id_prefix.len() == 2
            && spec.id_prefix.bytes().all(|b| b.is_ascii_lowercase()))
    {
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

/// Validates a collection spec and fills in derived defaults (`id_prefix`, `type_name`).
pub fn normalize_collection_spec(spec: &Collection) -> Result<Collection> {
    validate_collection_spec(spec)?;
    let mut out = spec.clone();
    if out.type_name.is_empty() {
        out.type_name = out.name.clone();
    }
    if out.id_prefix.is_empty() {
        out.id_prefix = derive_id_prefix(&out.name);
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
/// `"superusers/{id}"`, `"people/{id}"`, `"groups/{id}"`, or `"apps/{id}"`.
pub fn validate_owner(owner: &str) -> Result<()> {
    if owner == "household" {
        return Ok(());
    }
    if let Some((prefix, id)) = owner.split_once('/') {
        if matches!(prefix, "users" | "superusers" | "people" | "groups" | "apps")
            && ids::validate(id).is_ok()
        {
            return Ok(());
        }
    }
    Err(Error::invalid(format!(
        "owner \"{owner}\" must be \"household\", \"users/{{id}}\", \"people/{{id}}\", \"groups/{{id}}\", or \"apps/{{id}}\""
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
            match s
                .strip_prefix(collection.as_str())
                .and_then(|r| r.strip_prefix('/'))
            {
                Some(id) if ids::validate(id).is_ok() => Ok(()),
                _ => Err(bad(&format!("a path like \"{collection}/<id>\""))),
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
                f("people", ref_array("people"), false),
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
                f("attendees", ref_array("people"), false),
            ],
            policy: None,
        }
    }

    pub(crate) fn receipts() -> Collection {
        Collection {
            name: "receipts".into(),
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
            type_name: "task".into(),
            id_prefix: "tk".into(),
            description: String::new(),
            fields: vec![
                f("title", Kind::String, true),
                f("list", Kind::String, false),
                f("done", Kind::Bool, false),
                f("due_time", Kind::Timestamp, false),
                f("complete_time", Kind::Timestamp, false),
                f("assignees", ref_array("people"), false),
                f("notes", Kind::String, false),
            ],
            policy: None,
        }
    }

    pub(crate) fn documents() -> Collection {
        Collection {
            name: "documents".into(),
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

    pub(crate) fn register_all(store: &Store) {
        register(
            store,
            &[
                "places",
                "events",
                "receipts",
                "transactions",
                "photos",
                "tasks",
                "documents",
            ],
        );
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
    fn fresh_schema_only_has_people_builtin() {
        let p = people_collection();
        assert_eq!(p.name, "people");
        assert_eq!(p.type_name, "person");
        assert_eq!(p.id_prefix, "pe");
        let names: Vec<&str> = p.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["display_name", "role", "email", "phone"]);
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
        let mut photo = json!({"blob": "blobs/b1", "people": ["people/june", "receipts/x"]})
            .as_object()
            .unwrap()
            .clone();
        assert!(test_schemas::photos().validate(&mut photo).is_err());
    }

    #[test]
    fn owners() {
        validate_owner("household").unwrap();
        validate_owner("people/june").unwrap();
        validate_owner("groups/household").unwrap();
        validate_owner("apps/invoice-bot").unwrap();
        assert!(validate_owner("june").is_err());
        assert!(validate_owner("unknown/foo").is_err());
        assert!(owners_match("household", "people/alex", &["groups/household".into()]));
        assert!(owners_match("people/alex", "people/alex", &[]));
        assert!(!owners_match("people/sam", "people/alex", &["groups/household".into()]));
    }

    #[test]
    fn validate_collection_spec_rejects_reserved_names() {
        for &reserved in RESERVED_COLLECTION_NAMES {
            let spec = Collection {
                name: reserved.into(),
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
        assert!(is_valid_collection_ref("people"));
        assert!(is_valid_collection_ref("recipes"));
        assert!(!is_valid_collection_ref("blobs"));
        assert!(!is_valid_collection_ref("apps"));
        assert!(!is_valid_collection_ref("bindings"));
        assert!(!is_valid_collection_ref("schema"));
    }

    #[test]
    fn validate_collection_spec_rejects_reserved_reference_targets_and_unknown_json_fields() {
        for bad_target in ["apps", "invites", "schema", "bindings", "sandboxes", "Bad"] {
            let spec = Collection {
                name: "notes".into(),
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
                }],
                policy: None,
            };
            assert!(
                matches!(validate_collection_spec(&spec), Err(Error::InvalidArgument(_))),
                "reference target {bad_target} should be rejected"
            );
        }

        for good_target in ["people", "blobs", "recipes"] {
            let spec = Collection {
                name: "notes".into(),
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
        for bad in ["", "Recipes", "1recipes", "my-recipes", &"a".repeat(49)] {
            let spec = Collection {
                name: bad.into(),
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

        // id_prefix derivation edge cases
        assert_eq!(derive_id_prefix("recipes"), "re");
        assert_eq!(derive_id_prefix("a1_items"), "ai");
        assert_eq!(derive_id_prefix("a_b"), "ab");
        assert_eq!(derive_id_prefix("x"), "xx");
        assert_eq!(derive_id_prefix("x1"), "xx");

        let normalized = normalize_collection_spec(&Collection {
            name: "a1_items".into(),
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
                type_name: "recipe".into(),
                id_prefix: "rp".into(),
                description: String::new(),
                fields: vec![Field {
                    name: reserved.into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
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
                    name: "title".into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
                },
            ],
            policy: None,
        };
        assert!(validate_collection_spec(&dup_top).is_err());

        // Duplicate nested fields
        let dup_nested = Collection {
            name: "recipes".into(),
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
                        },
                        Field {
                            name: "note".into(),
                            kind: Kind::Number,
                            required: false,
                            description: String::new(),
                        },
                    ],
                },
                required: false,
                description: String::new(),
            }],
            policy: None,
        };
        assert!(validate_collection_spec(&dup_nested).is_err());

        // Empty enum & empty object rejected
        let empty_enum = Collection {
            name: "recipes".into(),
            type_name: "recipe".into(),
            id_prefix: "rp".into(),
            description: String::new(),
            fields: vec![Field {
                name: "meal".into(),
                kind: Kind::Enum { values: vec![] },
                required: false,
                description: String::new(),
            }],
            policy: None,
        };
        assert!(validate_collection_spec(&empty_enum).is_err());

        let empty_obj = Collection {
            name: "recipes".into(),
            type_name: "recipe".into(),
            id_prefix: "rp".into(),
            description: String::new(),
            fields: vec![Field {
                name: "meta".into(),
                kind: Kind::Object { fields: vec![] },
                required: false,
                description: String::new(),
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
                        {"name": "chef", "kind": "reference", "collection": "people"},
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
        assert_eq!(reference_targets(&spec), vec!["people"]);

        let mut data = json!({
            "title": "Chili",
            "meta": {
                "cooked_time": "2026-10-09T10:30:00-07:00",
                "cost": {"amount": 18.5, "currency_code": "USD"},
                "chef": "people/june",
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

//! The v1 core types: the shared shapes every app agrees on.
//!
//! Each collection holds one type. A record's top level may only hold that
//! type's fields; anything app-specific goes under `ext.<app namespace>`.
//! The fields here are a first draft to refine with real apps.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::{ids, timefmt, Error, Result};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Kind {
    String,
    /// A string limited to a fixed set of values.
    Enum {
        values: &'static [&'static str],
    },
    Number,
    Bool,
    /// An RFC 3339 timestamp, stored in canonical UTC form.
    Timestamp,
    /// `{"amount": 412.88, "currency_code": "USD"}`.
    Money,
    /// A resource path into the named collection, such as `people/june`.
    Reference {
        collection: &'static str,
    },
    Array {
        of: Box<Kind>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Field {
    pub name: &'static str,
    #[serde(flatten)]
    pub kind: Kind,
    pub required: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Collection {
    /// Plural collection identifier used in paths, such as `receipts`.
    pub name: &'static str,
    /// Singular type name, such as `receipt`.
    pub type_name: &'static str,
    /// Two-letter prefix for generated IDs.
    pub id_prefix: &'static str,
    pub fields: Vec<Field>,
}

const fn f(name: &'static str, kind: Kind, required: bool) -> Field {
    Field {
        name,
        kind,
        required,
    }
}

fn reference_array(collection: &'static str) -> Kind {
    Kind::Array {
        of: Box::new(Kind::Reference { collection }),
    }
}

pub fn collections() -> Vec<Collection> {
    use Kind::*;
    vec![
        Collection {
            name: "people",
            type_name: "person",
            id_prefix: "pe",
            fields: vec![
                f("display_name", String, true),
                f(
                    "role",
                    Enum {
                        values: &["admin", "member", "guest"],
                    },
                    true,
                ),
                f("email", String, false),
                f("phone", String, false),
                // Who looks after this person (for children): they may see
                // this person's personal records. Only admins set it.
                f("guardians", reference_array("people"), false),
            ],
        },
        Collection {
            name: "photos",
            type_name: "photo",
            id_prefix: "ph",
            fields: vec![
                f(
                    "blob",
                    Reference {
                        collection: "blobs",
                    },
                    true,
                ),
                f("capture_time", Timestamp, false),
                f("caption", String, false),
                f("people", reference_array("people"), false),
                f(
                    "place",
                    Reference {
                        collection: "places",
                    },
                    false,
                ),
            ],
        },
        Collection {
            name: "events",
            type_name: "event",
            id_prefix: "ev",
            fields: vec![
                f("title", String, true),
                f("start_time", Timestamp, true),
                f("end_time", Timestamp, false),
                f(
                    "place",
                    Reference {
                        collection: "places",
                    },
                    false,
                ),
                f("attendees", reference_array("people"), false),
            ],
        },
        Collection {
            name: "receipts",
            type_name: "receipt",
            id_prefix: "rc",
            fields: vec![
                f("merchant", String, true),
                f("purchase_time", Timestamp, true),
                f("total", Money, true),
                f("tax", Money, false),
                f("line_item_count", Number, false),
                f(
                    "attachment",
                    Reference {
                        collection: "blobs",
                    },
                    false,
                ),
            ],
        },
        Collection {
            name: "transactions",
            type_name: "transaction",
            id_prefix: "tx",
            fields: vec![
                f("description", String, true),
                f("post_time", Timestamp, true),
                f("amount", Money, true),
                f("account", String, false),
            ],
        },
        Collection {
            name: "places",
            type_name: "place",
            id_prefix: "pl",
            fields: vec![
                f("display_name", String, true),
                f("address", String, false),
                f("latitude", Number, false),
                f("longitude", Number, false),
            ],
        },
        Collection {
            name: "tasks",
            type_name: "task",
            id_prefix: "tk",
            fields: vec![
                f("title", String, true),
                // Which list it's on, such as "Groceries" or "Chores".
                f("list", String, false),
                f("done", Bool, false),
                f("due_time", Timestamp, false),
                f("complete_time", Timestamp, false),
                f("assignees", reference_array("people"), false),
                f("notes", String, false),
            ],
        },
        Collection {
            name: "documents",
            type_name: "document",
            id_prefix: "dc",
            fields: vec![
                f("title", String, true),
                f(
                    "blob",
                    Reference {
                        collection: "blobs",
                    },
                    false,
                ),
                f("kind", String, false),
            ],
        },
    ]
}

pub fn collection(name: &str) -> Result<Collection> {
    collections()
        .into_iter()
        .find(|c| c.name == name)
        .ok_or_else(|| Error::NotFound(format!("no collection named \"{name}\"")))
}

/// Owners are the whole household or one person.
pub fn validate_owner(owner: &str) -> Result<()> {
    if owner == "household" {
        return Ok(());
    }
    match owner.strip_prefix("people/") {
        Some(id) if ids::validate(id).is_ok() => Ok(()),
        _ => Err(Error::invalid(format!(
            "owner \"{owner}\" must be \"household\" or a person path like \"people/june\""
        ))),
    }
}

fn is_namespace(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

impl Collection {
    /// Checks a record's fields and normalizes timestamps in place.
    pub fn validate(&self, data: &mut Map<String, Value>) -> Result<()> {
        for key in data.keys() {
            if key != "ext" && !self.fields.iter().any(|f| f.name == key) {
                return Err(Error::invalid(format!(
                    "{} has no field \"{key}\"; put app-specific fields under ext.<app>",
                    self.type_name
                )));
            }
        }
        for field in &self.fields {
            match data.get_mut(field.name) {
                None | Some(Value::Null) => {
                    if field.required {
                        return Err(Error::invalid(format!(
                            "{}.{} is required",
                            self.type_name, field.name
                        )));
                    }
                    data.remove(field.name);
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
            Some(s) if values.contains(&s) => Ok(()),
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
            match s.strip_prefix(collection).and_then(|r| r.strip_prefix('/')) {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn receipt(v: Value) -> Result<Map<String, Value>> {
        let mut data = v.as_object().unwrap().clone();
        collection("receipts")?.validate(&mut data)?;
        Ok(data)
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
        assert!(collection("photos").unwrap().validate(&mut photo).is_err());
    }

    #[test]
    fn owners() {
        validate_owner("household").unwrap();
        validate_owner("people/june").unwrap();
        assert!(validate_owner("june").is_err());
    }
}

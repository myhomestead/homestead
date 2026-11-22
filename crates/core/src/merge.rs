//! JSON Merge Patch (RFC 7396), the update format AEP-134 asks for.

use serde_json::Value;

pub fn apply(target: &mut Value, patch: &Value) {
    match patch {
        Value::Object(patch_map) => {
            if !target.is_object() {
                *target = Value::Object(Default::default());
            }
            let target_map = target.as_object_mut().expect("object");
            for (key, value) in patch_map {
                if value.is_null() {
                    target_map.remove(key);
                } else {
                    apply(target_map.entry(key.clone()).or_insert(Value::Null), value);
                }
            }
        }
        other => *target = other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rfc_7396_example() {
        let mut target = json!({"title": "Goodbye!", "author": {"given": "John", "family": "Doe"}, "tags": ["example", "sample"], "content": "This will be unchanged"});
        let patch = json!({"title": "Hello!", "phone": "+01-123-456-7890", "author": {"family": null}, "tags": ["example"]});
        apply(&mut target, &patch);
        assert_eq!(
            target,
            json!({"title": "Hello!", "author": {"given": "John"}, "tags": ["example"], "content": "This will be unchanged", "phone": "+01-123-456-7890"})
        );
    }
}

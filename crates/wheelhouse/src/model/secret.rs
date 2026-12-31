//! Keeps the values of secrets away from the screen.

use serde_json::{Map, Value};
use wheelhouse_core::Object;

/// The text in the place of each value of a secret.
pub const HIDDEN: &str = "(hidden)";
/// The text in the place of a value that a change replaces.
const NEW: &str = "(hidden, a new value)";
/// `kubectl apply` writes the whole object into this annotation.
const LAST_APPLIED: &str = "kubectl.kubernetes.io/last-applied-configuration";
const PARTS: [&str; 2] = ["data", "stringData"];

fn annotations(json: &mut Value) -> Option<&mut Map<String, Value>> {
    json.pointer_mut("/metadata/annotations")?.as_object_mut()
}

/// Returns the copy of the object that `kubectl apply` wrote.
fn last_applied(object: &Object) -> Option<&Value> {
    object.json()["metadata"]["annotations"].get(LAST_APPLIED)
}

/// Returns the JSON without the values of a secret. `earlier` is the content before a
/// change, whose replaced values have another text.
fn hide(object: &Object, earlier: Option<&Object>) -> Value {
    let mut json = object.json().clone();
    if object.kind() != "Secret" {
        return json;
    }
    for part in PARTS {
        let values = json.get_mut(part).and_then(Value::as_object_mut);
        for (key, value) in values.into_iter().flatten() {
            let old = earlier.map(|earlier| &earlier.json()[part][key]);
            let is_new = old.is_some_and(|old| old != value);
            *value = if is_new { NEW } else { HIDDEN }.into();
        }
    }
    if let Some(copy) = annotations(&mut json).and_then(|all| all.get_mut(LAST_APPLIED)) {
        *copy = HIDDEN.into();
    }
    json
}

/// Converts to YAML in the order that Kubernetes users know.
fn yaml(json: Value) -> String {
    Object::new(json).map_or_else(|error| error.to_string(), |object| object.yaml())
}

/// Returns the YAML without the values of a secret.
pub fn readable_yaml(object: &Object) -> String {
    yaml(hide(object, None))
}

/// Returns the YAML for a comparison. The values that the cluster writes are not part
/// of it, because they change with each request.
pub fn comparable_yaml(object: &Object, earlier: Option<&Object>) -> String {
    let mut json = hide(object, earlier);
    if let Some(json) = json.as_object_mut() {
        json.remove("status");
    }
    if let Some(metadata) = json["metadata"].as_object_mut() {
        for name in ["creationTimestamp", "generation", "resourceVersion", "uid"] {
            metadata.remove(name);
        }
    }
    yaml(json)
}

/// Returns an edited object with the values that the user did not see. A value whose key the
/// original does not have in the same part stays hidden, and [`has_hidden_values`] finds it.
/// The copy of `kubectl apply` is not necessary, so the function removes an unknown one.
pub fn restore_values(edited: &Object, original: Option<&Object>) -> Object {
    if edited.kind() != "Secret" {
        return edited.clone();
    }
    let mut json = edited.json().clone();
    for part in PARTS {
        let values = json.get_mut(part).and_then(Value::as_object_mut);
        for (key, value) in values.into_iter().flatten() {
            let known = original.and_then(|original| original.json()[part].get(key));
            if let Some(known) = known.filter(|_| value == HIDDEN) {
                *value = known.clone();
            }
        }
    }
    if let Some(annotations) = annotations(&mut json)
        && annotations
            .get(LAST_APPLIED)
            .is_some_and(|copy| copy == HIDDEN)
    {
        match original.and_then(last_applied) {
            Some(copy) => annotations.insert(LAST_APPLIED.to_owned(), copy.clone()),
            None => annotations.remove(LAST_APPLIED),
        };
    }
    // The object keeps its name, so it stays valid.
    Object::new(json).unwrap_or_else(|_| edited.clone())
}

/// Returns whether an object contains the text in the place of a value. The cluster would
/// store the text.
pub fn has_hidden_values(object: &Object) -> bool {
    let is_hidden = |value: &Value| value == HIDDEN || value == NEW;
    let mut parts = PARTS
        .iter()
        .filter_map(|part| object.json()[part].as_object());
    object.kind() == "Secret" && parts.any(|values| values.values().any(is_hidden))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const VALUE: &str = "aHVudGVyMg==";

    fn object(kind: &str, token: &str) -> Object {
        let applied = format!(r#"{{"data":{{"token":"{token}"}}}}"#);
        Object::new(json!({
            "apiVersion": "v1",
            "kind": kind,
            "metadata": {
                "name": "api",
                "annotations": {"kubectl.kubernetes.io/last-applied-configuration": applied},
            },
            "data": {"token": token},
        }))
        .unwrap()
    }

    #[test]
    fn the_yaml_of_a_secret_has_no_values() {
        let secret = readable_yaml(&object("Secret", VALUE));
        assert!(secret.contains("token:") && !secret.contains(VALUE));
        assert!(readable_yaml(&object("ConfigMap", VALUE)).contains(VALUE));
    }

    #[test]
    fn a_comparison_marks_a_new_value() {
        let (old, new) = (object("Secret", VALUE), object("Secret", "bmV3"));
        let text = comparable_yaml(&new, Some(&old));
        assert!(text.contains(NEW) && !text.contains("bmV3"));
        assert!(!comparable_yaml(&old, Some(&old)).contains(NEW));
    }

    #[test]
    fn an_edit_keeps_the_hidden_values() {
        let secret = object("Secret", VALUE);
        let text = readable_yaml(&secret).replace("name: api", "name: api\n  labels:\n    a: b");
        let edited = Object::parse_manifest(&text).unwrap().remove(0);
        let restored = restore_values(&edited, Some(&secret));
        assert_eq!(restored.json()["data"]["token"], VALUE);
        assert!(has_hidden_values(&edited) && !has_hidden_values(&restored));
        assert_eq!(restored.json()["metadata"]["labels"]["a"], "b");
        assert_eq!(last_applied(&restored), last_applied(&secret));
    }

    #[test]
    fn an_object_loses_an_unknown_copy_of_kubectl() {
        let text = readable_yaml(&object("Secret", VALUE));
        let text = text.replace("name: api", "name: other");
        let edited = Object::parse_manifest(&text).unwrap().remove(0);
        assert_eq!(last_applied(&edited), Some(&json!(HIDDEN)));
        let new = Object::new(json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "metadata": {"name": "other"},
        }));
        for original in [None, Some(&new.unwrap())] {
            let restored = restore_values(&edited, original);
            assert_eq!(last_applied(&restored), None);
            assert!(has_hidden_values(&restored));
        }
        // The text is a usual value in another object.
        let text = text.replace("kind: Secret", "kind: ConfigMap");
        let other = Object::parse_manifest(&text).unwrap().remove(0);
        assert_eq!(restore_values(&other, None), other);
    }

    #[test]
    fn a_value_without_an_original_stays_hidden() {
        let secret = object("Secret", VALUE);
        let text = readable_yaml(&secret);
        // A value of `data` is in base64, and one of `stringData` is not.
        for (known, unknown) in [("token:", "password:"), ("\ndata:", "\nstringData:")] {
            let edited = Object::parse_manifest(&text.replace(known, unknown)).unwrap();
            let restored = restore_values(&edited[0], Some(&secret));
            assert!(has_hidden_values(&restored), "{unknown}");
            assert!(!restored.json().to_string().contains("null"), "{unknown}");
        }
    }
}

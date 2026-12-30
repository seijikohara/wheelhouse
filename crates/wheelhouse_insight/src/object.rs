//! The identity of objects, and access to their JSON.
//!
//! The index operator of [`Value`] returns null for a missing item, so the crate
//! reads objects without a check of each level.

use std::fmt;

use jiff::Timestamp;
use serde_json::Value;

/// Identifies an object of a cluster.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectRef {
    /// The API group, such as `apps`. The core group has an empty name.
    pub group: String,
    /// The kind, such as `Deployment`.
    pub kind: String,
    /// The namespace. An object of the whole cluster has none.
    pub namespace: Option<String>,
    /// The name.
    pub name: String,
}

impl ObjectRef {
    /// Creates a reference. An empty namespace means an object of the whole cluster.
    pub fn new(group: &str, kind: &str, namespace: &str, name: &str) -> Self {
        Self {
            group: group.to_owned(),
            kind: kind.to_owned(),
            namespace: (!namespace.is_empty()).then(|| namespace.to_owned()),
            name: name.to_owned(),
        }
    }

    /// Returns the identity of an object. Returns `None` if the object has no kind
    /// or no name.
    pub fn of(object: &Value) -> Option<Self> {
        let (kind, name) = (text(&object["kind"]), name(object));
        (!kind.is_empty() && !name.is_empty())
            .then(|| Self::new(group(object), kind, namespace(object), name))
    }
}

impl fmt::Display for ObjectRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} ", self.kind)?;
        if let Some(namespace) = &self.namespace {
            write!(formatter, "{namespace}/")?;
        }
        formatter.write_str(&self.name)
    }
}

/// Returns the objects of a list, such as a `PodList`.
///
/// The API server leaves out the kind of the items in a list. The function adds
/// the kind, because all functions of this crate need it.
pub fn list_items(list: Value) -> Vec<Value> {
    let Value::Object(mut list) = list else {
        return Vec::new();
    };
    let kind = list
        .get("kind")
        .and_then(Value::as_str)
        .and_then(|kind| kind.strip_suffix("List"))
        .filter(|kind| !kind.is_empty())
        .map(str::to_owned);
    let version = list.get("apiVersion").cloned();
    let Some(Value::Array(mut items)) = list.remove("items") else {
        return Vec::new();
    };
    // The items of a list with the kind `List` have their own kinds.
    if let (Some(kind), Some(version)) = (kind, version) {
        for item in items.iter_mut().filter_map(Value::as_object_mut) {
            item.entry("kind").or_insert_with(|| kind.clone().into());
            item.entry("apiVersion").or_insert_with(|| version.clone());
        }
    }
    items
}

/// Returns a text, or an empty text if the value has another type.
pub(crate) fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// Returns the items of an array, or no items if the value has another type.
pub(crate) fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Returns the entries of a map with texts as values, such as labels.
pub(crate) fn text_entries(value: &Value) -> impl Iterator<Item = (&str, &str)> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.as_str(), value.as_str()?)))
}

/// Returns a point in time.
pub(crate) fn time(value: &Value) -> Option<Timestamp> {
    value.as_str()?.parse().ok()
}

/// Returns the API group of an object.
pub(crate) fn group(object: &Value) -> &str {
    group_of_version(text(&object["apiVersion"]))
}

/// Returns the group in an API version, such as `apps` in `apps/v1`.
pub(crate) fn group_of_version(version: &str) -> &str {
    version.split_once('/').map_or("", |(group, _)| group)
}

pub(crate) fn name(object: &Value) -> &str {
    text(&object["metadata"]["name"])
}

pub(crate) fn namespace(object: &Value) -> &str {
    text(&object["metadata"]["namespace"])
}

/// Returns the item of an array with the given name.
pub(crate) fn named<'a>(array: &'a Value, name: &str) -> Option<&'a Value> {
    items(array).iter().find(|item| item["name"] == name)
}

/// Returns a condition in the status of an object.
pub(crate) fn condition<'a>(object: &'a Value, kind: &str) -> Option<&'a Value> {
    items(&object["status"]["conditions"])
        .iter()
        .find(|condition| condition["type"] == kind)
}

/// Returns a condition if it has the given status: `True`, `False`, or `Unknown`.
pub(crate) fn condition_with<'a>(object: &'a Value, kind: &str, status: &str) -> Option<&'a Value> {
    condition(object, kind).filter(|condition| condition["status"] == status)
}

/// Returns the owner that controls an object.
pub(crate) fn controller(object: &Value) -> Option<&Value> {
    items(&object["metadata"]["ownerReferences"])
        .iter()
        .find(|owner| owner["controller"] == true)
}

/// Returns whether a container of the initialization runs next to the other
/// containers.
pub(crate) fn is_sidecar(container: &Value) -> bool {
    container["restartPolicy"] == "Always"
}

/// Returns the containers that run at the same time in a pod.
pub(crate) fn long_running_containers(spec: &Value) -> impl Iterator<Item = &Value> {
    let sidecars = items(&spec["initContainers"])
        .iter()
        .filter(|container| is_sidecar(container));
    items(&spec["containers"]).iter().chain(sidecars)
}

/// Returns the pod template of a workload.
pub(crate) fn template(workload: &Value) -> &Value {
    if workload["kind"] == "CronJob" {
        &workload["spec"]["jobTemplate"]["spec"]["template"]
    } else {
        &workload["spec"]["template"]
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_identity_ignores_the_version() {
        let object = |version: &str| {
            json!({
                "apiVersion": version,
                "kind": "HorizontalPodAutoscaler",
                "metadata": {"namespace": "shop", "name": "api"},
            })
        };
        let reference = ObjectRef::of(&object("autoscaling/v2")).unwrap();
        assert_eq!(
            Some(&reference),
            ObjectRef::of(&object("autoscaling/v1")).as_ref()
        );
        assert_eq!(reference.to_string(), "HorizontalPodAutoscaler shop/api");
        assert_eq!(ObjectRef::new("", "Node", "", "a").to_string(), "Node a");
    }

    #[test]
    fn an_object_without_an_identity_has_no_reference() {
        for object in [
            json!(null),
            json!([]),
            json!({"kind": "Pod"}),
            json!({"metadata": {"name": "a"}}),
            json!({"kind": 1, "metadata": {"name": []}}),
        ] {
            assert_eq!(ObjectRef::of(&object), None, "{object}");
        }
    }

    #[test]
    fn the_items_of_a_list_get_the_kind() {
        let items = list_items(json!({
            "kind": "PodList",
            "apiVersion": "v1",
            "items": [{"metadata": {"name": "a"}}],
        }));
        assert_eq!(
            ObjectRef::of(&items[0]),
            Some(ObjectRef::new("", "Pod", "", "a"))
        );

        let mixed = json!({"kind": "Service", "metadata": {"name": "a"}});
        let list = json!({"kind": "List", "apiVersion": "v1", "items": [mixed]});
        assert_eq!(list_items(list), [mixed]);

        assert!(list_items(json!({"kind": "PodList"})).is_empty());
        assert!(list_items(json!("PodList")).is_empty());
    }
}

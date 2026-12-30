//! The comparison of the same object in two clusters or namespaces.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use serde_json::{Map, Value};

use crate::{
    Quantity,
    object::{items, text},
};

/// The metadata that identifies an object, or that the API server sets.
const IGNORED_METADATA: [&str; 11] = [
    "creationTimestamp",
    "deletionGracePeriodSeconds",
    "deletionTimestamp",
    "generateName",
    "generation",
    "managedFields",
    "name",
    "namespace",
    "resourceVersion",
    "selfLink",
    "uid",
];

/// The fields of `spec` that the cluster assigns.
const ASSIGNED_FIELDS: [&str; 5] = [
    "clusterIP",
    "clusterIPs",
    "healthCheckNodePort",
    "nodeName",
    "volumeName",
];

/// The annotations that controllers and `kubectl` set.
const IGNORED_ANNOTATIONS: [&str; 13] = [
    "control-plane.alpha.kubernetes.io/leader",
    "deployment.kubernetes.io/desired-replicas",
    "deployment.kubernetes.io/max-replicas",
    "deployment.kubernetes.io/revision",
    "deployment.kubernetes.io/revision-history",
    "deprecated.daemonset.template.generation",
    "kubectl.kubernetes.io/last-applied-configuration",
    "kubectl.kubernetes.io/restartedAt",
    "pv.kubernetes.io/bind-completed",
    "pv.kubernetes.io/bound-by-controller",
    "volume.beta.kubernetes.io/storage-provisioner",
    "volume.kubernetes.io/selected-node",
    "volume.kubernetes.io/storage-provisioner",
];

/// The labels that controllers set. They also appear in selectors.
const IGNORED_LABELS: [&str; 9] = [
    "batch.kubernetes.io/controller-uid",
    "batch.kubernetes.io/job-name",
    "controller-revision-hash",
    "controller-uid",
    "job-name",
    "kubernetes.io/metadata.name",
    "pod-template-generation",
    "pod-template-hash",
    "statefulset.kubernetes.io/pod-name",
];

/// Kubernetes adds a volume with this prefix and with a random end to each pod.
const ACCESS_VOLUME_PREFIX: &str = "kube-api-access-";

/// The maps that contain amounts of resources.
const QUANTITY_MAPS: [&str; 9] = [
    "allocatable",
    "capacity",
    "default",
    "defaultRequest",
    "hard",
    "limits",
    "max",
    "min",
    "requests",
];

/// The arrays of texts without a meaningful order.
const SETS: [&str; 16] = [
    "accessModes",
    "add",
    "apiGroups",
    "drop",
    "externalIPs",
    "finalizers",
    "hosts",
    "loadBalancerSourceRanges",
    "mountOptions",
    "namespaces",
    "nonResourceURLs",
    "policyTypes",
    "resourceNames",
    "resources",
    "values",
    "verbs",
];

/// A field with different values in two objects.
#[derive(Clone, Debug, PartialEq)]
pub struct Difference {
    /// The place of the field.
    pub path: FieldPath,
    /// The value in the first object.
    pub left: Side,
    /// The value in the second object.
    pub right: Side,
}

/// The value of a field in one of the two objects.
#[derive(Clone, Debug, PartialEq)]
pub enum Side {
    /// The object does not contain the field.
    Absent,
    /// The object contains the value.
    Value(Value),
    /// The object contains a value of a Secret, which must stay secret.
    Hidden,
}

/// The place of a field in an object.
///
/// The text form is `spec.containers[api].env[LOG_LEVEL].value`.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FieldPath(pub Vec<PathSegment>);

/// A step in a [`FieldPath`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PathSegment {
    /// A key in a map.
    Field(String),
    /// The identity of an item in an array, such as the name of a container.
    Item(String),
    /// The position of an item in an array, from zero.
    Index(usize),
}

impl fmt::Display for FieldPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (position, segment) in self.0.iter().enumerate() {
            match segment {
                // A key such as `app.kubernetes.io/name` looks like many fields.
                PathSegment::Field(key) if key.contains(['.', '/']) => {
                    write!(formatter, "[\"{key}\"]")?;
                }
                PathSegment::Field(key) if position == 0 => formatter.write_str(key)?,
                PathSegment::Field(key) => write!(formatter, ".{key}")?,
                PathSegment::Item(name) => write!(formatter, "[{name}]")?,
                PathSegment::Index(index) => write!(formatter, "[{index}]")?,
            }
        }
        Ok(())
    }
}

/// Returns the meaningful differences between two objects.
///
/// The function ignores the name, the namespace, the status, and everything that a
/// cluster assigns. Arrays with named items, such as containers and variables,
/// match by the name. The amounts `1000m` and `1` are equal. If one of the objects
/// is a Secret, the result does not contain the values of its keys.
pub fn compare(left: &Value, right: &Value) -> Vec<Difference> {
    let mut comparison = Comparison {
        hides_data: [left, right]
            .iter()
            .any(|object| object["kind"] == "Secret"),
        path: Vec::new(),
        differences: Vec::new(),
    };
    comparison.compare_objects(&without_status(left), &without_status(right));
    comparison.differences
}

/// Returns a copy of an object without the parts that differ in each cluster.
fn without_status(object: &Value) -> Value {
    let mut object = strip(object, &mut Vec::new());
    if let Some(object) = object.as_object_mut() {
        object.remove("status");
    }
    object
}

/// Copies a value without the ignored fields. The path contains the keys of the
/// maps above the value.
fn strip<'a>(value: &'a Value, path: &mut Vec<&'a str>) -> Value {
    match value {
        Value::Object(fields) => {
            let mut kept = Map::new();
            for (key, value) in fields {
                if is_ignored(path, key, value) {
                    continue;
                }
                path.push(key);
                let stripped = strip(value, path);
                path.pop();
                // A map that contained only ignored fields is as good as absent.
                if stripped != *value && is_empty(&stripped) {
                    continue;
                }
                kept.insert(key.clone(), stripped);
            }
            kept.into()
        }
        Value::Array(items) => items
            .iter()
            .filter(|item| !text(&item["name"]).starts_with(ACCESS_VOLUME_PREFIX))
            .map(|item| strip(item, path))
            .collect(),
        _ => value.clone(),
    }
}

fn is_ignored(path: &[&str], key: &str, value: &Value) -> bool {
    match path {
        ["metadata"] => IGNORED_METADATA.contains(&key),
        // A Service without an address has the text `None`, and works differently.
        ["spec"] if key.starts_with("clusterIP") => {
            *value != "None" && items(value).iter().all(|address| address != "None")
        }
        ["spec"] => ASSIGNED_FIELDS.contains(&key),
        ["spec", "ports"] => key == "nodePort",
        ["spec", "claimRef"] | ["metadata", "ownerReferences"] => {
            matches!(key, "uid" | "resourceVersion")
        }
        [.., "annotations"] => IGNORED_ANNOTATIONS.contains(&key),
        [.., "labels" | "matchLabels"] => IGNORED_LABELS.contains(&key),
        _ => false,
    }
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(fields) => fields.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

struct Comparison {
    hides_data: bool,
    path: Vec<PathSegment>,
    differences: Vec<Difference>,
}

impl Comparison {
    fn compare_objects(&mut self, left: &Value, right: &Value) {
        let mut keys = BTreeSet::new();
        for object in [left, right] {
            keys.extend(object.as_object().into_iter().flat_map(Map::keys));
        }
        for key in keys {
            self.path.push(PathSegment::Field(key.clone()));
            let (left, right) = (&left[key.as_str()], &right[key.as_str()]);
            if self.is_secret_map() {
                // Each key becomes a difference, also if the whole map is absent.
                self.compare_objects(left, right);
            } else {
                self.compare_values(left, right);
            }
            self.path.pop();
        }
    }

    /// Returns whether the path leads to the map with the values of a Secret.
    fn is_secret_map(&self) -> bool {
        self.hides_data
            && matches!(&self.path[..], [PathSegment::Field(field)] if is_secret_field(field))
    }

    fn is_secret_value(&self) -> bool {
        self.hides_data
            && matches!(&self.path[..], [PathSegment::Field(field), _, ..] if is_secret_field(field))
    }

    fn compare_values(&mut self, left: &Value, right: &Value) {
        if left == right || self.is_same_quantity(left, right) {
            return;
        }
        match (left, right) {
            (Value::Object(_), Value::Object(_)) => self.compare_objects(left, right),
            (Value::Array(left_items), Value::Array(right_items)) => {
                self.compare_arrays(left_items, right_items);
            }
            _ => self.report(left, right),
        }
    }

    fn compare_arrays(&mut self, left: &[Value], right: &[Value]) {
        let field = self.path.iter().rev().find_map(|segment| match segment {
            PathSegment::Field(field) => Some(field.clone()),
            _ => None,
        });
        let field = field.unwrap_or_default();
        if let (Some(left), Some(right)) = keyed(&field, left, right) {
            let keys: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
            for key in keys {
                self.path.push(PathSegment::Item(key.clone()));
                let side = |items: &BTreeMap<String, &Value>| {
                    items.get(key).copied().cloned().unwrap_or_default()
                };
                self.compare_values(&side(&left), &side(&right));
                self.path.pop();
            }
        } else if left.iter().chain(right).any(Value::is_object) {
            for index in 0..left.len().max(right.len()) {
                self.path.push(PathSegment::Index(index));
                let side = |items: &[Value]| items.get(index).cloned().unwrap_or_default();
                self.compare_values(&side(left), &side(right));
                self.path.pop();
            }
        } else if !(SETS.contains(&field.as_str()) && sorted(left) == sorted(right)) {
            // One value inserted into the arguments of a command moves all others, so
            // a list of the positions would hide the change.
            self.report(&left.into(), &right.into());
        }
    }

    fn is_same_quantity(&self, left: &Value, right: &Value) -> bool {
        let holds_quantity = match &self.path[..] {
            [.., PathSegment::Field(field)] if field == "sizeLimit" => true,
            [.., PathSegment::Field(map), PathSegment::Field(_)] => {
                QUANTITY_MAPS.contains(&map.as_str())
            }
            _ => false,
        };
        holds_quantity && quantity(left).is_some_and(|left| Some(left) == quantity(right))
    }

    fn report(&mut self, left: &Value, right: &Value) {
        let side = |value: &Value| match value {
            Value::Null => Side::Absent,
            _ if self.is_secret_value() => Side::Hidden,
            _ => Side::Value(value.clone()),
        };
        self.differences.push(Difference {
            path: FieldPath(self.path.clone()),
            left: side(left),
            right: side(right),
        });
    }
}

fn is_secret_field(field: &str) -> bool {
    matches!(field, "data" | "stringData")
}

fn quantity(value: &Value) -> Option<Quantity> {
    match value {
        Value::String(text) => text.parse().ok(),
        Value::Number(number) => number.to_string().parse().ok(),
        _ => None,
    }
}

fn sorted(items: &[Value]) -> Vec<String> {
    let mut texts: Vec<String> = items.iter().map(Value::to_string).collect();
    texts.sort_unstable();
    texts
}

type Keyed<'a> = Option<BTreeMap<String, &'a Value>>;

/// Returns the items of two arrays by their identity. Returns `None` if the items
/// have no unique identity.
fn keyed<'a>(field: &str, left: &'a [Value], right: &'a [Value]) -> (Keyed<'a>, Keyed<'a>) {
    let identities: &[fn(&Value) -> Option<String>] = match field {
        "volumeMounts" => &[|item| field_text(item, "mountPath")],
        "volumeDevices" => &[|item| field_text(item, "devicePath")],
        "hostAliases" => &[|item| field_text(item, "ip")],
        "tls" => &[|item| field_text(item, "secretName")],
        "paths" => &[|item| field_text(item, "path")],
        "topologySpreadConstraints" => &[|item| field_text(item, "topologyKey")],
        "ownerReferences" | "subjects" => &[|item| {
            Some(format!(
                "{} {}",
                field_text(item, "kind")?,
                field_text(item, "name")?
            ))
        }],
        // Only the rules of an Ingress have a host. A rule without a host matches
        // every host.
        "rules" => &[|item| {
            let host = field_text(item, "host");
            (host.is_some() || !item["http"].is_null()).then(|| host.unwrap_or("*".to_owned()))
        }],
        "tolerations" => &[|item| item.is_object().then(|| item.to_string())],
        "ports" => &[|item| field_text(item, "name"), port_identity],
        _ => &[
            |item| field_text(item, "name"),
            |item| field_text(&item["metadata"], "name"),
        ],
    };
    for identity in identities {
        let by_key = |items: &'a [Value]| {
            let map: Option<BTreeMap<String, &Value>> = items
                .iter()
                .map(|item| Some((identity(item)?, item)))
                .collect();
            map.filter(|map| map.len() == items.len())
        };
        if let (Some(left), Some(right)) = (by_key(left), by_key(right)) {
            return (Some(left), Some(right));
        }
    }
    (None, None)
}

fn field_text(item: &Value, field: &str) -> Option<String> {
    item[field].as_str().map(str::to_owned)
}

/// The number of a port in a Service or in a container, with the protocol.
fn port_identity(item: &Value) -> Option<String> {
    let number = item["containerPort"]
        .as_u64()
        .or_else(|| item["port"].as_u64())?;
    let protocol = item["protocol"].as_str().unwrap_or("TCP");
    Some(format!("{number}/{protocol}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Writes each difference as `path: left -> right`.
    fn lines(left: &Value, right: &Value) -> Vec<String> {
        let side = |side: &Side| match side {
            Side::Absent => "absent".to_owned(),
            Side::Value(value) => value.to_string(),
            Side::Hidden => "hidden".to_owned(),
        };
        compare(left, right)
            .iter()
            .map(|difference| {
                let (left, right) = (side(&difference.left), side(&difference.right));
                format!("{}: {left} -> {right}", difference.path)
            })
            .collect()
    }

    fn deployment(container: Value) -> Value {
        json!({"kind": "Deployment", "spec": {"template": {"spec": {"containers": [container]}}}})
    }

    #[test]
    fn the_parts_that_a_cluster_assigns_are_ignored() {
        let service = |uid: &str, address: &str, node_port: u16| {
            json!({
                "kind": "Service",
                "metadata": {
                    "name": "api",
                    "namespace": uid,
                    "uid": uid,
                    "resourceVersion": uid,
                    "generation": node_port,
                    "creationTimestamp": uid,
                    "managedFields": [uid],
                    "annotations": {"kubectl.kubernetes.io/last-applied-configuration": uid},
                    "ownerReferences": [{"kind": "Shop", "name": "main", "uid": uid}],
                },
                "spec": {
                    "clusterIP": address,
                    "clusterIPs": [address],
                    "ports": [{"port": 80, "nodePort": node_port}],
                },
                "status": {"loadBalancer": {"ingress": [{"ip": address}]}},
            })
        };
        let mut right = service("b", "10.1.0.1", 30002);
        assert!(lines(&service("a", "10.0.0.1", 30001), &right).is_empty());
        // An empty map and an absent map have the same meaning after the removal.
        right["metadata"]
            .as_object_mut()
            .unwrap()
            .remove("annotations");
        assert!(lines(&service("a", "10.0.0.1", 30001), &right).is_empty());
    }

    #[test]
    fn a_headless_service_differs_from_one_with_an_address() {
        let service = |address: &str| json!({"spec": {"type": "ClusterIP", "clusterIP": address, "clusterIPs": [address]}});
        assert_eq!(
            lines(&service("None"), &service("10.0.0.1")),
            [
                r#"spec.clusterIP: "None" -> absent"#,
                r#"spec.clusterIPs: ["None"] -> absent"#,
            ]
        );
    }

    #[test]
    fn named_items_match_in_any_order() {
        let left = deployment(json!({
            "name": "api",
            "env": [{"name": "A", "value": "1"}, {"name": "B", "value": "2"}],
            "ports": [{"containerPort": 80}, {"containerPort": 81, "protocol": "UDP"}],
            "volumeMounts": [{"name": "x", "mountPath": "/a"}, {"name": "x", "mountPath": "/b"}],
        }));
        let right = deployment(json!({
            "name": "api",
            "env": [{"name": "C", "value": "3"}, {"name": "B", "value": "9"}, {"name": "A", "value": "1"}],
            "ports": [{"containerPort": 81, "protocol": "UDP"}, {"containerPort": 80}],
            "volumeMounts": [{"name": "x", "mountPath": "/b"}, {"name": "x", "mountPath": "/a"}],
        }));
        let prefix = "spec.template.spec.containers[api].env";
        assert_eq!(
            lines(&left, &right),
            [
                format!(r#"{prefix}[B].value: "2" -> "9""#),
                format!(r#"{prefix}[C]: absent -> {{"name":"C","value":"3"}}"#),
            ]
        );
    }

    #[test]
    fn items_without_a_unique_name_match_by_position() {
        let object = |values: [&str; 2]| {
            let variable = |value: &str| json!({"name": "A", "value": value});
            deployment(json!({"name": "api", "env": values.map(variable)}))
        };
        assert_eq!(
            lines(&object(["1", "2"]), &object(["1", "3"])),
            [r#"spec.template.spec.containers[api].env[1].value: "2" -> "3""#]
        );
    }

    #[test]
    fn equal_amounts_are_not_a_difference() {
        let object = |cpu: Value, memory: &str| {
            deployment(json!({
                "name": "api",
                "resources": {"requests": {"cpu": cpu, "memory": memory}},
            }))
        };
        assert!(lines(&object(json!("1000m"), "1Gi"), &object(json!(1), "1024Mi")).is_empty());
        assert_eq!(
            lines(&object(json!("1"), "1Gi"), &object(json!("2"), "1Gi")),
            [r#"spec.template.spec.containers[api].resources.requests.cpu: "1" -> "2""#]
        );
        // The same texts are different values outside of the amounts.
        let labels = |value: &str| json!({"metadata": {"labels": {"size": value}}});
        assert_eq!(lines(&labels("1"), &labels("1000m")).len(), 1);
    }

    #[test]
    fn only_the_order_of_a_set_is_ignored() {
        let object = |hosts: [&str; 2], args: [&str; 2]| json!({"spec": {"tls": [{"hosts": hosts}], "args": args}});
        let left = object(["a", "b"], ["-a", "-b"]);
        assert!(lines(&left, &object(["b", "a"], ["-a", "-b"])).is_empty());
        assert_eq!(
            lines(&left, &object(["a", "b"], ["-b", "-a"])),
            [r#"spec.args: ["-a","-b"] -> ["-b","-a"]"#]
        );
        assert_eq!(
            lines(&left, &object(["a", "c"], ["-a", "-b"])),
            [r#"spec.tls[0].hosts: ["a","b"] -> ["a","c"]"#]
        );
    }

    #[test]
    fn the_values_of_a_secret_stay_hidden() {
        let secret = |data: Value| {
            json!({
                "kind": "Secret",
                "type": "Opaque",
                "metadata": {"annotations":
                    {"kubectl.kubernetes.io/last-applied-configuration": data.to_string()}},
                "data": data,
            })
        };
        let left = secret(json!({"same": "c2FtZQ==", "other": "bGVmdA==", "old": "b2xk"}));
        let right = secret(json!({"same": "c2FtZQ==", "other": "cmlnaHQ=", "new": "bmV3"}));
        assert_eq!(
            lines(&left, &right),
            [
                "data.new: absent -> hidden",
                "data.old: hidden -> absent",
                "data.other: hidden -> hidden",
            ]
        );
        let without_data = json!({"kind": "Secret", "type": "Opaque"});
        assert_eq!(
            lines(&without_data, &right),
            [
                "data.new: absent -> hidden",
                "data.other: absent -> hidden",
                "data.same: absent -> hidden",
            ]
        );
        // A value with an unexpected form is also a value of the Secret.
        let broken = json!({"kind": "Secret", "type": "Opaque", "data": {"same": {"a": "b"}}});
        for left in [&broken, &secret(json!({"same": {"a": "c"}}))] {
            for difference in compare(left, &right) {
                assert!(!matches!(difference.left, Side::Value(_)), "{difference:?}");
                assert!(
                    !matches!(difference.right, Side::Value(_)),
                    "{difference:?}"
                );
            }
        }
    }

    #[test]
    fn a_pod_ignores_the_volume_with_its_access_token() {
        let pod = |suffix: &str| {
            let name = format!("kube-api-access-{suffix}");
            json!({"kind": "Pod", "spec": {
                "nodeName": suffix,
                "containers": [{"name": "api", "volumeMounts": [{"name": name, "mountPath": "/a"}]}],
                "volumes": [{"name": name}],
            }})
        };
        assert!(lines(&pod("a"), &pod("b")).is_empty());
    }

    #[test]
    fn keys_with_dots_have_quotes_in_the_path() {
        let object =
            |value: &str| json!({"metadata": {"labels": {"app.kubernetes.io/version": value}}});
        assert_eq!(
            lines(&object("1"), &object("2")),
            [r#"metadata.labels["app.kubernetes.io/version"]: "1" -> "2""#]
        );
    }

    #[test]
    fn any_value_can_be_compared() {
        assert!(compare(&json!(null), &json!([])).is_empty());
        assert_eq!(
            lines(&json!({"a": [1, {"b": null}]}), &json!({"a": {"b": 1}})),
            [r#"a: [1,{"b":null}] -> {"b":1}"#]
        );
    }
}

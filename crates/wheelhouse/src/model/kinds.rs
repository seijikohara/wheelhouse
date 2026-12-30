//! The names of types, and the references to objects of both engine crates.

use gpui_kit::SharedString;
use serde_json::Value;
use wheelhouse_core::{ObjectRef, Resource, ResourceType, Section};
use wheelhouse_insight as insight;

use crate::format;

/// Identifies a type by its group and its kind. The version does not matter, because
/// the app uses only the preferred one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KindId {
    pub group: String,
    pub kind: String,
}

/// The types that run pods.
pub const WORKLOADS: [&str; 6] = [
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "ReplicaSet",
    "Job",
    "ReplicationController",
];

impl KindId {
    pub fn new(group: &str, kind: &str) -> Self {
        Self {
            group: group.to_owned(),
            kind: kind.to_owned(),
        }
    }

    pub fn of(resource: &ResourceType) -> Self {
        Self::new(&resource.group, &resource.kind)
    }

    /// Returns the form in the settings, such as `apps/Deployment`.
    pub fn key(&self) -> String {
        format!("{}/{}", self.group, self.kind)
    }
}

/// Returns whether the pods of the object have logs that the app can merge.
pub fn has_logs(resource: &ResourceType) -> bool {
    resource.kind == "Pod" && resource.group.is_empty()
        || WORKLOADS.contains(&resource.kind.as_str())
        || resource.kind == "Service" && resource.group.is_empty()
}

/// Returns the names of the containers of a pod, or of the pods of a workload. The
/// containers that prepare the pod are last.
pub fn containers(object: &Value) -> Vec<String> {
    let template = ["/spec/jobTemplate/spec/template", "/spec/template", ""];
    let pod = template
        .iter()
        .filter_map(|pointer| object.pointer(pointer))
        .find(|pod| pod.pointer("/spec/containers").is_some());
    let Some(pod) = pod else {
        return Vec::new();
    };
    ["/spec/containers", "/spec/initContainers"]
        .into_iter()
        .flat_map(|pointer| items(pod, pointer))
        .map(|container| text(container, "/name").to_owned())
        .collect()
}

/// Returns whether the deletion of an object of the type also deletes other objects
/// that do not depend on it, such as everything in a namespace.
pub fn has_contents(resource: &ResourceType) -> bool {
    matches!(
        (resource.group.as_str(), resource.kind.as_str()),
        ("", "Namespace") | ("apiextensions.k8s.io", "CustomResourceDefinition")
    )
}

/// Returns whether the Mac can forward a port of an object of the type.
pub fn has_ports(resource: &ResourceType) -> bool {
    matches!(
        (resource.group.as_str(), resource.kind.as_str()),
        ("", "Pod" | "Service") | ("apps", _)
    )
}

/// Returns the ports in the description of an object with their names.
pub fn ports(object: &Value) -> Vec<(u16, String)> {
    let port = |value: &Value, number: &str| {
        let number = value.get(number)?.as_u64()?;
        Some((u16::try_from(number).ok()?, text(value, "/name").to_owned()))
    };
    let service = items(object, "/spec/ports");
    let mut ports: Vec<_> = service
        .iter()
        .filter_map(|value| port(value, "port"))
        .collect();
    for pointer in ["/spec/containers", "/spec/template/spec/containers"] {
        let containers = items(object, pointer).iter();
        let values = containers.flat_map(|container| items(container, "/ports"));
        ports.extend(values.filter_map(|value| port(value, "containerPort")));
    }
    ports
}

/// Returns the name of a type in the sidebar, such as "Deployments".
pub fn plural(resource: &ResourceType) -> SharedString {
    format::plural(&resource.kind).into()
}

pub fn section_name(section: Section) -> &'static str {
    match section {
        Section::Workloads => "Workloads",
        Section::Network => "Network",
        Section::Config => "Config",
        Section::Storage => "Storage",
        Section::Access => "Access",
        Section::Cluster => "Cluster",
        Section::Custom => "Custom",
    }
}

/// Returns the types that the window lists. The order within a section follows the
/// importance for a person who runs programs, and then the name.
pub fn listed(resources: Vec<Resource>) -> Vec<Resource> {
    const FIRST: [&str; 9] = [
        "Pod",
        "Deployment",
        "StatefulSet",
        "DaemonSet",
        "Job",
        "CronJob",
        "Service",
        "Ingress",
        "Node",
    ];
    let mut resources: Vec<Resource> = resources
        .into_iter()
        .filter(|resource| resource.supports("list") && resource.supports("watch"))
        // The core group has the same events.
        .filter(|resource| resource.resource.group != "events.k8s.io")
        .collect();
    let position = |resource: &Resource| {
        FIRST
            .iter()
            .position(|kind| *kind == resource.resource.kind)
            .filter(|_| resource.section != Section::Custom)
            .unwrap_or(FIRST.len())
    };
    // The sort is stable, so the names of the engine stay in order.
    resources.sort_by_key(|resource| {
        let group = (resource.section == Section::Custom).then(|| resource.resource.group.clone());
        (resource.section, group, position(resource))
    });
    resources
}

/// Converts a reference to the form of the explanations.
pub fn to_insight(object: &ObjectRef) -> insight::ObjectRef {
    insight::ObjectRef::new(
        &object.resource.group,
        &object.resource.kind,
        object.namespace().unwrap_or_default(),
        object.name(),
    )
}

/// Returns the text at a path of an object, or an empty text.
pub fn text<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// Returns the items of a list at a path of an object.
pub fn items<'a>(value: &'a Value, pointer: &str) -> &'a [Value] {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::Api as _, testing::InventedEngine};

    #[test]
    fn important_types_are_first() {
        let resources = InventedEngine::default()
            .staging
            .resources(&wheelhouse_core::Control::default())
            .unwrap();
        let kinds: Vec<String> = listed(resources)
            .into_iter()
            .map(|resource| resource.resource.kind)
            .collect();
        assert_eq!(kinds[..3], ["Pod", "Deployment", "StatefulSet"]);
        let position = |kind: &str| kinds.iter().position(|other| other == kind).unwrap();
        assert!(position("Service") < position("NetworkPolicy"));
        assert!(position("Certificate") < position("Dashboard"));
    }

    #[test]
    fn a_type_has_a_key_for_the_settings() {
        assert_eq!(KindId::new("apps", "Deployment").key(), "apps/Deployment");
        assert_eq!(KindId::new("", "Pod").key(), "/Pod");
    }
}

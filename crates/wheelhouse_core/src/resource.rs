//! Names the types and the objects of the Kubernetes API.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, request::encode};

/// A type of objects in the API of a cluster.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ResourceType {
    /// The API group. The text is empty for the core group.
    pub group: String,
    /// The version of the group, such as `v1`.
    pub version: String,
    /// The name of the type, such as `Deployment`.
    pub kind: String,
    /// The name in the paths of the API, such as `deployments`.
    pub plural: String,
    /// Whether every object belongs to a namespace.
    pub is_namespaced: bool,
}

impl ResourceType {
    /// Creates a type with a namespace.
    pub fn namespaced(group: &str, version: &str, kind: &str, plural: &str) -> Self {
        Self {
            group: group.to_owned(),
            version: version.to_owned(),
            kind: kind.to_owned(),
            plural: plural.to_owned(),
            is_namespaced: true,
        }
    }

    /// Creates a type without a namespace.
    pub fn cluster_wide(group: &str, version: &str, kind: &str, plural: &str) -> Self {
        Self {
            is_namespaced: false,
            ..Self::namespaced(group, version, kind, plural)
        }
    }

    /// Returns the type of pods.
    pub fn pods() -> Self {
        Self::namespaced("", "v1", "Pod", "pods")
    }

    /// Returns the type of nodes.
    pub fn nodes() -> Self {
        Self::cluster_wide("", "v1", "Node", "nodes")
    }

    pub(crate) fn secrets() -> Self {
        Self::namespaced("", "v1", "Secret", "secrets")
    }

    pub(crate) fn config_maps() -> Self {
        Self::namespaced("", "v1", "ConfigMap", "configmaps")
    }

    /// Returns the type of events.
    pub fn events() -> Self {
        Self::namespaced("", "v1", "Event", "events")
    }

    pub(crate) fn jobs() -> Self {
        Self::namespaced("batch", "v1", "Job", "jobs")
    }

    pub(crate) fn replica_sets() -> Self {
        Self::namespaced("apps", "v1", "ReplicaSet", "replicasets")
    }

    pub(crate) fn controller_revisions() -> Self {
        Self::namespaced("apps", "v1", "ControllerRevision", "controllerrevisions")
    }

    /// Returns the group and the version in the form of a manifest.
    pub fn api_version(&self) -> String {
        match self.group.as_str() {
            "" => self.version.clone(),
            group => format!("{group}/{}", self.version),
        }
    }

    /// Returns whether the type has a group and a name, in any version.
    pub(crate) fn is(&self, group: &str, kind: &str) -> bool {
        self.group == group && self.kind == kind
    }

    /// Returns the path of all objects, or of the objects in a namespace.
    pub(crate) fn path(&self, namespace: Option<&str>) -> String {
        let root = if self.group.is_empty() { "api" } else { "apis" };
        let api_version = self.api_version();
        match namespace {
            Some(namespace) if self.is_namespaced => format!(
                "/{root}/{api_version}/namespaces/{}/{}",
                encode(namespace),
                self.plural
            ),
            _ => format!("/{root}/{api_version}/{}", self.plural),
        }
    }
}

/// The name of an object within its type.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ObjectKey {
    /// The namespace. `None` if the type has no namespaces.
    pub namespace: Option<String>,
    /// The name.
    pub name: String,
}

/// Identifies an object of a cluster.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ObjectRef {
    /// The type.
    pub resource: ResourceType,
    /// The name.
    pub key: ObjectKey,
}

impl ObjectRef {
    /// Creates a reference. The function ignores the namespace if the type has no
    /// namespaces.
    pub fn new(resource: ResourceType, namespace: Option<&str>, name: &str) -> Self {
        let namespace = namespace.filter(|_| resource.is_namespaced);
        Self {
            key: ObjectKey {
                namespace: namespace.map(str::to_owned),
                name: name.to_owned(),
            },
            resource,
        }
    }

    /// Returns the namespace.
    pub fn namespace(&self) -> Option<&str> {
        self.key.namespace.as_deref()
    }

    /// Returns the name.
    pub fn name(&self) -> &str {
        &self.key.name
    }

    /// Returns the name in the form of `kubectl`, such as `deployment/web`.
    pub fn label(&self) -> String {
        format!("{}/{}", self.resource.kind.to_lowercase(), self.key.name)
    }

    pub(crate) fn path(&self) -> String {
        format!(
            "{}/{}",
            self.resource.path(self.namespace()),
            encode(&self.key.name)
        )
    }

    /// Returns the path of a part of the object, such as its scale.
    pub(crate) fn subresource(&self, name: &str) -> String {
        format!("{}/{name}", self.path())
    }
}

/// The object that another object belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Owner {
    /// The group and the version of the type.
    pub api_version: String,
    /// The type.
    pub kind: String,
    /// The name.
    pub name: String,
    /// The identifier.
    pub uid: String,
    /// Whether the owner manages the object.
    pub is_controller: bool,
}

impl Owner {
    /// Reads the owners in the metadata of an object.
    pub(crate) fn read_all(metadata: &Value) -> Vec<Self> {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let owners = metadata["ownerReferences"].as_array().into_iter().flatten();
        owners
            .map(|owner| Self {
                api_version: text(&owner["apiVersion"]),
                kind: text(&owner["kind"]),
                name: text(&owner["name"]),
                uid: text(&owner["uid"]),
                is_controller: owner["controller"].as_bool().unwrap_or_default(),
            })
            .collect()
    }
}

/// The part of the app that shows a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    /// Programs that run, such as pods and jobs.
    Workloads,
    /// The connections between programs.
    Network,
    /// The settings of programs, and the limits of namespaces.
    Config,
    /// Volumes.
    Storage,
    /// Accounts and permissions.
    Access,
    /// The cluster itself, such as nodes and namespaces.
    Cluster,
    /// Types that are not part of Kubernetes.
    Custom,
}

impl Section {
    /// Finds the section of a type.
    pub(crate) fn of(group: &str, kind: &str) -> Self {
        match (group, kind) {
            ("", "Pod" | "ReplicationController" | "PodTemplate") | ("apps" | "batch", _) => {
                Self::Workloads
            }
            ("", "Service" | "Endpoints")
            | ("networking.k8s.io" | "discovery.k8s.io" | "gateway.networking.k8s.io", _) => {
                Self::Network
            }
            ("", "ConfigMap" | "Secret" | "ResourceQuota" | "LimitRange")
            | ("autoscaling" | "policy", _) => Self::Config,
            ("", "PersistentVolume" | "PersistentVolumeClaim") | ("storage.k8s.io", _) => {
                Self::Storage
            }
            ("", "ServiceAccount")
            | (
                "rbac.authorization.k8s.io"
                | "authorization.k8s.io"
                | "authentication.k8s.io"
                | "certificates.k8s.io",
                _,
            ) => Self::Access,
            ("" | "metrics.k8s.io", _) => Self::Cluster,
            // The built-in groups end with this domain, but some add-ons use it, too.
            (group, _) if BUILT_IN_GROUPS.contains(&group) => Self::Cluster,
            _ => Self::Custom,
        }
    }
}

/// The groups of Kubernetes itself that belong to [`Section::Cluster`].
const BUILT_IN_GROUPS: [&str; 10] = [
    "admissionregistration.k8s.io",
    "apiextensions.k8s.io",
    "apiregistration.k8s.io",
    "coordination.k8s.io",
    "events.k8s.io",
    "flowcontrol.apiserver.k8s.io",
    "internal.apiserver.k8s.io",
    "node.k8s.io",
    "resource.k8s.io",
    "scheduling.k8s.io",
];

/// A type in the API of a cluster together with its abilities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resource {
    /// The type.
    pub resource: ResourceType,
    /// The part of the app that shows the type.
    pub section: Section,
    /// The short names for the search, such as `deploy`.
    pub short_names: Vec<String>,
    /// The categories, such as `all`.
    pub categories: Vec<String>,
    /// The possible actions, such as `list`.
    pub verbs: Vec<String>,
    /// The parts of an object with their own path, such as `scale`.
    pub subresources: Vec<String>,
}

impl Resource {
    /// Returns whether the API supports an action, such as `delete`. The user can
    /// still have no permission.
    pub fn supports(&self, verb: &str) -> bool {
        self.verbs.iter().any(|supported| supported == verb)
    }
}

/// Splits the group and the version of a manifest.
pub(crate) fn split_api_version(api_version: &str) -> (&str, &str) {
    api_version.rsplit_once('/').unwrap_or(("", api_version))
}

/// Finds a type by its group and its name. Prefers the same version.
pub(crate) fn find_type<'a>(
    resources: &'a [Resource],
    api_version: &str,
    kind: &str,
) -> Result<&'a Resource, Error> {
    let (group, version) = split_api_version(api_version);
    let same_kind = || {
        resources
            .iter()
            .filter(|resource| resource.resource.is(group, kind))
    };
    same_kind()
        .find(|resource| resource.resource.version == version)
        .or_else(|| same_kind().next())
        .ok_or_else(|| {
            Error::NotFound(format!(
                "The cluster has no type {kind} in {api_version}. Install its definition first"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_paths_follow_the_rules_of_the_api() {
        let pod = ObjectRef::new(ResourceType::pods(), Some("shop"), "web");
        assert_eq!(pod.path(), "/api/v1/namespaces/shop/pods/web");
        assert_eq!(
            pod.subresource("log"),
            "/api/v1/namespaces/shop/pods/web/log"
        );
        assert_eq!(ResourceType::pods().path(None), "/api/v1/pods");
        let node = ObjectRef::new(ResourceType::nodes(), Some("ignored"), "a");
        assert_eq!(node.path(), "/api/v1/nodes/a");
        let role = ResourceType::cluster_wide(
            "rbac.authorization.k8s.io",
            "v1",
            "ClusterRole",
            "clusterroles",
        );
        assert_eq!(
            ObjectRef::new(role, None, "system:node").path(),
            "/apis/rbac.authorization.k8s.io/v1/clusterroles/system%3Anode"
        );
    }

    #[test]
    fn every_type_has_a_section() {
        for (group, kind, section) in [
            ("", "Pod", Section::Workloads),
            ("batch", "CronJob", Section::Workloads),
            ("", "Service", Section::Network),
            ("networking.k8s.io", "Ingress", Section::Network),
            ("", "Secret", Section::Config),
            ("policy", "PodDisruptionBudget", Section::Config),
            ("", "PersistentVolumeClaim", Section::Storage),
            ("storage.k8s.io", "StorageClass", Section::Storage),
            ("", "ServiceAccount", Section::Access),
            ("rbac.authorization.k8s.io", "Role", Section::Access),
            ("", "Node", Section::Cluster),
            ("scheduling.k8s.io", "PriorityClass", Section::Cluster),
            ("cert-manager.io", "Certificate", Section::Custom),
            ("snapshot.storage.k8s.io", "VolumeSnapshot", Section::Custom),
        ] {
            assert_eq!(Section::of(group, kind), section, "{group} {kind}");
        }
    }
}

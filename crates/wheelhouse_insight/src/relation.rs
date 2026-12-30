//! The relations between the objects of a cluster.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::{
    ObjectRef, Snapshot,
    ingress::{backends, tls_secrets},
    object::{controller, group, group_of_version, items, name, namespace, template, text},
    selector::Selector,
};

/// Kubernetes adds a volume with this prefix to each pod. Its ConfigMap exists in
/// each namespace, so the relation has no meaning for the user.
const ACCESS_VOLUME_PREFIX: &str = "kube-api-access-";

/// The kinds that contain a pod template.
const WORKLOADS: [(&str, &str); 7] = [
    ("", "ReplicationController"),
    ("apps", "DaemonSet"),
    ("apps", "Deployment"),
    ("apps", "ReplicaSet"),
    ("apps", "StatefulSet"),
    ("batch", "CronJob"),
    ("batch", "Job"),
];

/// A relation between two objects.
///
/// The direction leads from the object that knows the other one, so requests flow
/// from an Ingress over a Service to a pod, and on to its ConfigMaps.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Relation {
    /// The object that contains the reference.
    pub from: ObjectRef,
    /// The meaning of the relation.
    pub kind: RelationKind,
    /// The object that the reference names.
    pub to: ObjectRef,
    /// Whether the target exists.
    pub target: Target,
    /// Whether the source works without the target.
    pub is_optional: bool,
}

/// The meaning of a relation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RelationKind {
    /// The source created the target, and removes it with itself.
    Owns,
    /// The labels of the target match the selector of the source.
    Selects,
    /// The source sends requests to the target.
    RoutesTo,
    /// The source needs the target, such as a ConfigMap, a Secret, or a volume.
    Uses,
    /// The source changes the number of pods of the target.
    Scales,
    /// The pod runs on the node.
    RunsOn,
}

/// Whether the target of a relation exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    /// The snapshot contains the target.
    Found,
    /// The target does not exist.
    Missing,
    /// The snapshot does not contain all objects of the kind.
    Unknown,
}

/// A name in a pod that points to another object of the same namespace.
struct Reference<'a> {
    kind: &'static str,
    name: &'a str,
    is_optional: bool,
}

/// Returns all relations of the objects in a snapshot.
///
/// A workload without pods has the relations of its pod template. A diagram thus
/// also shows the ConfigMaps of a workload with zero replicas.
pub fn relations(snapshot: &Snapshot) -> Vec<Relation> {
    let mut collector = Collector {
        snapshot,
        relations: Vec::new(),
    };
    for object in snapshot.objects() {
        collector.add_owners(object);
        let kind = (group(object), text(&object["kind"]));
        match kind {
            ("", "Pod") => {
                collector.add_references(object, &object["spec"]);
                let node = text(&object["spec"]["nodeName"]);
                collector.add_global(object, RelationKind::RunsOn, ("", "Node"), node);
            }
            ("", "Service") => collector.add_service(object),
            ("", "PersistentVolumeClaim") => {
                let spec = &object["spec"];
                let volume = text(&spec["volumeName"]);
                let class = text(&spec["storageClassName"]);
                collector.add_global(object, RelationKind::Uses, ("", "PersistentVolume"), volume);
                let storage_class = ("storage.k8s.io", "StorageClass");
                collector.add_global(object, RelationKind::Uses, storage_class, class);
            }
            ("networking.k8s.io", "Ingress") => collector.add_ingress(object),
            ("networking.k8s.io", "NetworkPolicy") => {
                // A missing selector matches all pods, as an empty one does.
                let selector = Selector::from_selector(&object["spec"]["podSelector"]);
                collector.add_selected(object, &selector);
            }
            ("policy", "PodDisruptionBudget") => {
                let selector = &object["spec"]["selector"];
                if !selector.is_null() {
                    collector.add_selected(object, &Selector::from_selector(selector));
                }
            }
            ("autoscaling", "HorizontalPodAutoscaler") => {
                let target = &object["spec"]["scaleTargetRef"];
                let group = group_of_version(text(&target["apiVersion"]));
                let (kind, name) = (text(&target["kind"]), text(&target["name"]));
                collector.add(object, RelationKind::Scales, (group, kind), name, false);
            }
            _ if WORKLOADS.contains(&kind) => {
                let is_part = controller(object).is_some();
                if !is_part && snapshot.pods_of(object).is_empty() {
                    collector.add_references(object, &template(object)["spec"]);
                }
            }
            _ => {}
        }
    }
    let mut relations = collector.relations;
    relations.sort_unstable();
    relations.dedup();
    relations
}

/// Returns the relations that belong into a diagram of one object.
///
/// The result contains everything that the object reaches, everything that reaches
/// the object, and everything that reaches the pods below the object. For a
/// Deployment, the result thus contains the Service and the Ingress in front of it.
pub fn relations_around(relations: &[Relation], object: &ObjectRef) -> Vec<Relation> {
    let mut outgoing: HashMap<&ObjectRef, Vec<usize>> = HashMap::new();
    let mut incoming: HashMap<&ObjectRef, Vec<usize>> = HashMap::new();
    for (index, relation) in relations.iter().enumerate() {
        outgoing.entry(&relation.from).or_default().push(index);
        incoming.entry(&relation.to).or_default().push(index);
    }
    let mut found = HashSet::new();
    let below = walk(
        relations,
        &outgoing,
        vec![object],
        |found| &found.to,
        &mut found,
    );
    let starts = below
        .into_iter()
        .filter(|reached| reached.kind == "Pod" || *reached == object)
        .collect();
    walk(
        relations,
        &incoming,
        starts,
        |found| &found.from,
        &mut found,
    );
    let mut found: Vec<usize> = found.into_iter().collect();
    found.sort_unstable();
    found
        .into_iter()
        .map(|index| relations[index].clone())
        .collect()
}

/// Follows the relations in one direction. Returns all objects on the way.
fn walk<'a>(
    relations: &'a [Relation],
    by_object: &HashMap<&'a ObjectRef, Vec<usize>>,
    starts: Vec<&'a ObjectRef>,
    next: impl Fn(&'a Relation) -> &'a ObjectRef,
    found: &mut HashSet<usize>,
) -> HashSet<&'a ObjectRef> {
    let mut reached: HashSet<&ObjectRef> = starts.iter().copied().collect();
    let mut open = starts;
    while let Some(object) = open.pop() {
        for index in by_object.get(object).into_iter().flatten() {
            found.insert(*index);
            let object = next(&relations[*index]);
            if reached.insert(object) {
                open.push(object);
            }
        }
    }
    reached
}

struct Collector<'s, 'a> {
    snapshot: &'s Snapshot<'a>,
    relations: Vec<Relation>,
}

impl Collector<'_, '_> {
    /// Adds a relation to an object in the namespace of the source.
    fn add(
        &mut self,
        from: &Value,
        kind: RelationKind,
        target: (&str, &str),
        name: &str,
        is_optional: bool,
    ) {
        self.add_target(from, kind, target, namespace(from), name, is_optional);
    }

    /// Adds a relation to an object of the whole cluster.
    fn add_global(&mut self, from: &Value, kind: RelationKind, target: (&str, &str), name: &str) {
        self.add_target(from, kind, target, "", name, false);
    }

    fn add_target(
        &mut self,
        from: &Value,
        kind: RelationKind,
        (group, target_kind): (&str, &str),
        namespace: &str,
        name: &str,
        is_optional: bool,
    ) {
        let Some(from) =
            ObjectRef::of(from).filter(|_| !target_kind.is_empty() && !name.is_empty())
        else {
            return;
        };
        let snapshot = self.snapshot;
        let target = if snapshot.get(group, target_kind, namespace, name).is_some() {
            Target::Found
        } else if snapshot.is_complete(group, target_kind) {
            Target::Missing
        } else {
            Target::Unknown
        };
        self.relations.push(Relation {
            from,
            kind,
            to: ObjectRef::new(group, target_kind, namespace, name),
            target,
            is_optional,
        });
    }

    fn add_owners(&mut self, object: &Value) {
        let Some(to) = ObjectRef::of(object) else {
            return;
        };
        for owner in items(&object["metadata"]["ownerReferences"]) {
            let group = group_of_version(text(&owner["apiVersion"]));
            let (kind, name) = (text(&owner["kind"]), text(&owner["name"]));
            if kind.is_empty() || name.is_empty() {
                continue;
            }
            // An object of the whole cluster can own an object of a namespace.
            let is_global = self.snapshot.get(group, kind, "", name).is_some();
            let namespace = if is_global { "" } else { namespace(object) };
            self.relations.push(Relation {
                from: ObjectRef::new(group, kind, namespace, name),
                kind: RelationKind::Owns,
                to: to.clone(),
                target: Target::Found,
                is_optional: false,
            });
        }
    }

    fn add_references(&mut self, object: &Value, spec: &Value) {
        for reference in references(spec) {
            let target = ("", reference.kind);
            let uses = RelationKind::Uses;
            self.add(object, uses, target, reference.name, reference.is_optional);
        }
        // The name of a claim for a short-lived volume contains the name of the pod.
        if object["kind"] == "Pod" {
            for volume in items(&spec["volumes"]) {
                if !volume["ephemeral"].is_null() {
                    let claim = format!("{}-{}", name(object), text(&volume["name"]));
                    let target = ("", "PersistentVolumeClaim");
                    self.add(object, RelationKind::Uses, target, &claim, false);
                }
            }
        }
    }

    fn add_service(&mut self, service: &Value) {
        let selector = Selector::from_labels(&service["spec"]["selector"]);
        // A Service without a selector gets its addresses from another program.
        if !selector.is_empty() {
            self.add_selected(service, &selector);
        }
    }

    fn add_selected(&mut self, object: &Value, selector: &Selector) {
        for pod in self.snapshot.pods_matching(namespace(object), selector) {
            self.add(object, RelationKind::Selects, ("", "Pod"), name(pod), false);
        }
    }

    fn add_ingress(&mut self, ingress: &Value) {
        for backend in backends(ingress) {
            let service = ("", "Service");
            self.add(
                ingress,
                RelationKind::RoutesTo,
                service,
                backend.service,
                false,
            );
        }
        for secret in tls_secrets(ingress) {
            self.add(ingress, RelationKind::Uses, ("", "Secret"), secret, false);
        }
        let class = text(&ingress["spec"]["ingressClassName"]);
        let target = ("networking.k8s.io", "IngressClass");
        self.add_global(ingress, RelationKind::Uses, target, class);
    }
}

/// Returns the names of other objects in the specification of a pod.
fn references(spec: &Value) -> Vec<Reference<'_>> {
    let mut references = References(Vec::new());
    for field in ["initContainers", "containers"] {
        for container in items(&spec[field]) {
            for source in items(&container["envFrom"]) {
                references.add("ConfigMap", &source["configMapRef"]);
                references.add("Secret", &source["secretRef"]);
            }
            for variable in items(&container["env"]) {
                references.add("ConfigMap", &variable["valueFrom"]["configMapKeyRef"]);
                references.add("Secret", &variable["valueFrom"]["secretKeyRef"]);
            }
        }
    }
    for secret in items(&spec["imagePullSecrets"]) {
        references.add("Secret", secret);
    }
    for volume in items(&spec["volumes"]) {
        if text(&volume["name"]).starts_with(ACCESS_VOLUME_PREFIX) {
            continue;
        }
        references.add("ConfigMap", &volume["configMap"]);
        for source in items(&volume["projected"]["sources"]) {
            references.add("ConfigMap", &source["configMap"]);
            references.add("Secret", &source["secret"]);
        }
        references.add_name("Secret", &volume["secret"], "secretName");
        let claim = &volume["persistentVolumeClaim"];
        references.add_name("PersistentVolumeClaim", claim, "claimName");
    }
    references.add_name("ServiceAccount", spec, "serviceAccountName");
    references.0
}

struct References<'a>(Vec<Reference<'a>>);

impl<'a> References<'a> {
    /// Adds a source with the common field for the name.
    fn add(&mut self, kind: &'static str, source: &'a Value) {
        self.add_name(kind, source, "name");
    }

    fn add_name(&mut self, kind: &'static str, source: &'a Value, field: &str) {
        if let Some(name) = source[field].as_str() {
            self.0.push(Reference {
                kind,
                name,
                is_optional: source["optional"] == true,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn object(version: &str, kind: &str, name: &str, spec: Value) -> Value {
        json!({
            "apiVersion": version,
            "kind": kind,
            "metadata": {"namespace": "shop", "name": name},
            "spec": spec,
        })
    }

    fn owned_by(mut object: Value, version: &str, kind: &str, name: &str) -> Value {
        object["metadata"]["ownerReferences"] =
            json!([{"apiVersion": version, "kind": kind, "name": name, "controller": true}]);
        object
    }

    /// Writes each relation as `Pod api -Uses-> Secret a`.
    fn lines(relations: &[Relation]) -> Vec<String> {
        relations
            .iter()
            .map(|relation| {
                let Relation { from, kind, to, .. } = relation;
                let (left, right) = (&from.name, &to.name);
                format!("{} {left} -{kind:?}-> {} {right}", from.kind, to.kind)
            })
            .collect()
    }

    fn shop() -> Vec<Value> {
        let selector = json!({"app": "api"});
        let mut pod = object(
            "v1",
            "Pod",
            "api-1-a",
            json!({
                "nodeName": "node-1",
                "serviceAccountName": "api",
                "imagePullSecrets": [{"name": "registry"}],
                "initContainers": [{"envFrom": [{"secretRef": {"name": "migration"}}]}],
                "containers": [{
                    "env": [
                        {"name": "A", "value": "a"},
                        {"name": "B", "valueFrom": {"secretKeyRef": {"name": "db", "key": "b"}}},
                        {"name": "C", "valueFrom": {"configMapKeyRef":
                            {"name": "extra", "key": "c", "optional": true}}},
                    ],
                    "envFrom": [{"configMapRef": {"name": "settings"}}],
                }],
                "volumes": [
                    {"name": "data", "persistentVolumeClaim": {"claimName": "data"}},
                    {"name": "scratch", "ephemeral": {"volumeClaimTemplate": {}}},
                    {"name": "tls", "secret": {"secretName": "tls"}},
                    {"name": "all", "projected": {"sources": [{"configMap": {"name": "settings"}}]}},
                    {"name": "kube-api-access-x", "projected": {"sources":
                        [{"configMap": {"name": "kube-root-ca.crt"}}]}},
                ],
            }),
        );
        pod["metadata"]["labels"] = selector.clone();
        let autoscaler = json!({"scaleTargetRef":
            {"apiVersion": "apps/v1", "kind": "Deployment", "name": "api"}});
        vec![
            owned_by(pod, "apps/v1", "ReplicaSet", "api-1"),
            owned_by(
                object("apps/v1", "ReplicaSet", "api-1", json!({})),
                "apps/v1",
                "Deployment",
                "api",
            ),
            object("apps/v1", "Deployment", "api", json!({})),
            object("v1", "Service", "api", json!({"selector": selector})),
            object("v1", "Service", "manual", json!({})),
            object(
                "networking.k8s.io/v1",
                "Ingress",
                "shop",
                json!({
                    "ingressClassName": "nginx",
                    "tls": [{"secretName": "shop-tls"}],
                    "rules": [{"http": {"paths": [
                        {"backend": {"service": {"name": "api", "port": {"number": 80}}}},
                        {"backend": {"service": {"name": "lost", "port": {"number": 80}}}},
                    ]}}],
                }),
            ),
            object(
                "autoscaling/v2",
                "HorizontalPodAutoscaler",
                "api",
                autoscaler,
            ),
            object(
                "policy/v1",
                "PodDisruptionBudget",
                "api",
                json!({
                    "selector": {"matchLabels": selector},
                }),
            ),
            object("policy/v1", "PodDisruptionBudget", "none", json!({})),
            object("networking.k8s.io/v1", "NetworkPolicy", "all", json!({})),
        ]
    }

    #[test]
    fn each_kind_of_reference_is_a_relation() {
        let objects = shop();
        let found = lines(&relations(&Snapshot::new(&objects)));
        for expected in [
            "ReplicaSet api-1 -Owns-> Pod api-1-a",
            "Deployment api -Owns-> ReplicaSet api-1",
            "Service api -Selects-> Pod api-1-a",
            "PodDisruptionBudget api -Selects-> Pod api-1-a",
            "NetworkPolicy all -Selects-> Pod api-1-a",
            "Ingress shop -RoutesTo-> Service api",
            "Ingress shop -RoutesTo-> Service lost",
            "Ingress shop -Uses-> Secret shop-tls",
            "Ingress shop -Uses-> IngressClass nginx",
            "HorizontalPodAutoscaler api -Scales-> Deployment api",
            "Pod api-1-a -RunsOn-> Node node-1",
            "Pod api-1-a -Uses-> ServiceAccount api",
            "Pod api-1-a -Uses-> Secret registry",
            "Pod api-1-a -Uses-> Secret migration",
            "Pod api-1-a -Uses-> Secret db",
            "Pod api-1-a -Uses-> Secret tls",
            "Pod api-1-a -Uses-> ConfigMap extra",
            "Pod api-1-a -Uses-> ConfigMap settings",
            "Pod api-1-a -Uses-> PersistentVolumeClaim data",
            "Pod api-1-a -Uses-> PersistentVolumeClaim api-1-a-scratch",
        ] {
            let count = found.iter().filter(|line| *line == expected).count();
            assert_eq!(count, 1, "{expected}");
        }
        assert_eq!(found.len(), 20, "{found:#?}");
    }

    #[test]
    fn a_relation_shows_whether_the_target_exists() {
        let objects = shop();
        let snapshot = Snapshot::new(&objects).with_complete_kinds([("", "Service")]);
        let relations = relations(&snapshot);
        let target = |name: &str| {
            let relation = relations.iter().find(|relation| relation.to.name == name);
            relation.map(|relation| (relation.target, relation.is_optional))
        };
        assert_eq!(target("api-1-a"), Some((Target::Found, false)));
        assert_eq!(target("lost"), Some((Target::Missing, false)));
        assert_eq!(target("db"), Some((Target::Unknown, false)));
        assert_eq!(target("extra"), Some((Target::Unknown, true)));
    }

    #[test]
    fn a_workload_without_pods_shows_the_references_of_its_template() {
        let template = json!({"spec": {"volumes": [{"configMap": {"name": "settings"}}]}});
        let job = json!({"jobTemplate": {"spec": {"template": template}}});
        let objects = [
            object("batch/v1", "CronJob", "report", job),
            object(
                "apps/v1",
                "Deployment",
                "idle",
                json!({"template": template}),
            ),
            owned_by(
                object(
                    "apps/v1",
                    "ReplicaSet",
                    "old",
                    json!({"template": template}),
                ),
                "apps/v1",
                "Deployment",
                "idle",
            ),
        ];
        let found = lines(&relations(&Snapshot::new(&objects)));
        assert_eq!(
            found,
            [
                "Deployment idle -Owns-> ReplicaSet old",
                "Deployment idle -Uses-> ConfigMap settings",
                "CronJob report -Uses-> ConfigMap settings",
            ]
        );
    }

    #[test]
    fn the_diagram_of_a_deployment_starts_at_the_ingress() {
        let mut objects = shop();
        let mut other = object(
            "v1",
            "Pod",
            "other",
            json!({
                "containers": [{"envFrom": [{"configMapRef": {"name": "settings"}}]}],
            }),
        );
        other["metadata"]["namespace"] = "shop".into();
        objects.push(other);
        let relations = relations(&Snapshot::new(&objects));
        let around = |kind: &str, group: &str, name: &str| {
            lines(&relations_around(
                &relations,
                &ObjectRef::new(group, kind, "shop", name),
            ))
        };
        let deployment = around("Deployment", "apps", "api");
        for expected in [
            "Ingress shop -RoutesTo-> Service api",
            "Service api -Selects-> Pod api-1-a",
            "Pod api-1-a -Uses-> ConfigMap settings",
            "HorizontalPodAutoscaler api -Scales-> Deployment api",
        ] {
            assert!(deployment.iter().any(|line| line == expected), "{expected}");
        }
        // Another user of the same ConfigMap does not belong to the Deployment.
        assert!(!deployment.iter().any(|line| line.starts_with("Pod other")));
        let settings = around("ConfigMap", "", "settings");
        assert!(settings.contains(&"Pod other -Uses-> ConfigMap settings".to_owned()));
        assert!(settings.contains(&"Deployment api -Owns-> ReplicaSet api-1".to_owned()));
        assert!(around("ConfigMap", "", "unknown").is_empty());
    }

    #[test]
    fn unknown_forms_have_no_relations() {
        let objects = [
            json!(null),
            object(
                "v1",
                "Pod",
                "a",
                json!({"containers": 1, "volumes": [null, {"secret": 1}]}),
            ),
            object("v1", "Service", "a", json!({"selector": "app"})),
            object(
                "networking.k8s.io/v1",
                "Ingress",
                "a",
                json!({"rules": [{"http": null}]}),
            ),
            object(
                "autoscaling/v2",
                "HorizontalPodAutoscaler",
                "a",
                json!(null),
            ),
        ];
        assert!(relations(&Snapshot::new(&objects)).is_empty());
    }
}

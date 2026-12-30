//! An index of the objects of a cluster.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::{
    ObjectRef,
    event::Event,
    object::{controller, group, group_of_version, name, namespace, text, text_entries},
    selector::Selector,
};

/// The API groups and kinds that the diagnosis reads.
///
/// Fetch as many of these kinds as the permissions allow. A missing kind only
/// makes the diagnosis less precise.
pub const DIAGNOSED_KINDS: [(&str, &str); 21] = [
    ("", "ConfigMap"),
    ("", "Event"),
    ("", "Namespace"),
    ("", "Node"),
    ("", "PersistentVolumeClaim"),
    ("", "Pod"),
    ("", "ReplicationController"),
    ("", "Secret"),
    ("", "Service"),
    ("", "ServiceAccount"),
    ("apps", "DaemonSet"),
    ("apps", "Deployment"),
    ("apps", "ReplicaSet"),
    ("apps", "StatefulSet"),
    ("autoscaling", "HorizontalPodAutoscaler"),
    ("batch", "CronJob"),
    ("batch", "Job"),
    ("networking.k8s.io", "Ingress"),
    ("networking.k8s.io", "IngressClass"),
    ("policy", "PodDisruptionBudget"),
    ("storage.k8s.io", "StorageClass"),
];

/// The levels of owners between a pod and its workload. The limit ends a circle in
/// broken references.
const MAX_OWNER_LEVELS: usize = 5;

/// The group, the kind, the namespace, and the name.
type Key<'a> = (&'a str, &'a str, &'a str, &'a str);

/// An index of the objects of one cluster at one moment.
///
/// The index borrows the objects, so its creation copies no JSON.
#[derive(Clone, Debug)]
pub struct Snapshot<'a> {
    objects: Vec<&'a Value>,
    by_key: HashMap<Key<'a>, &'a Value>,
    by_kind: HashMap<(&'a str, &'a str), Vec<&'a Value>>,
    /// The pods by the namespace and one label.
    pods_by_label: HashMap<(&'a str, &'a str, &'a str), Vec<&'a Value>>,
    pods_by_namespace: HashMap<&'a str, Vec<&'a Value>>,
    /// The objects by their controller.
    controlled: HashMap<Key<'a>, Vec<&'a Value>>,
    /// The events by the kind, the namespace, and the name. The latest is first.
    events: HashMap<(&'a str, &'a str, &'a str), Vec<Event<'a>>>,
    complete: HashSet<(&'a str, &'a str)>,
}

impl<'a> Snapshot<'a> {
    /// Creates the index. Each object needs the fields `apiVersion` and `kind`.
    /// [`list_items`](crate::list_items) adds the fields to the items of a list.
    pub fn new(objects: impl IntoIterator<Item = &'a Value>) -> Self {
        let mut snapshot = Self {
            objects: Vec::new(),
            by_key: HashMap::new(),
            by_kind: HashMap::new(),
            pods_by_label: HashMap::new(),
            pods_by_namespace: HashMap::new(),
            controlled: HashMap::new(),
            events: HashMap::new(),
            complete: HashSet::new(),
        };
        for object in objects {
            snapshot.add(object);
        }
        for events in snapshot.events.values_mut() {
            events.sort_by_key(|event| std::cmp::Reverse(event.last_seen));
        }
        snapshot
    }

    /// Names the kinds of which the snapshot contains every object.
    ///
    /// Only for these kinds, the crate reports that an object does not exist. Leave
    /// out a kind if the user may not read it, or if its download failed. The kinds
    /// have the form of [`DIAGNOSED_KINDS`]. The promise covers the namespaces of
    /// the objects in the snapshot.
    pub fn with_complete_kinds(
        mut self,
        kinds: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Self {
        self.complete.extend(kinds);
        self
    }

    fn add(&mut self, object: &'a Value) {
        let (group, kind) = (group(object), text(&object["kind"]));
        let (namespace, name) = (namespace(object), name(object));
        if kind == "Event" && matches!(group, "" | "events.k8s.io") {
            let event = Event::new(object);
            self.events.entry(event.target()).or_default().push(event);
            return;
        }
        if kind.is_empty() || name.is_empty() {
            return;
        }
        self.objects.push(object);
        self.by_key.insert((group, kind, namespace, name), object);
        self.by_kind.entry((group, kind)).or_default().push(object);
        if let Some(owner) = controller(object) {
            let key = (
                group_of_version(text(&owner["apiVersion"])),
                text(&owner["kind"]),
                namespace,
                text(&owner["name"]),
            );
            self.controlled.entry(key).or_default().push(object);
        }
        if (group, kind) == ("", "Pod") {
            self.pods_by_namespace
                .entry(namespace)
                .or_default()
                .push(object);
            for (key, value) in text_entries(&object["metadata"]["labels"]) {
                self.pods_by_label
                    .entry((namespace, key, value))
                    .or_default()
                    .push(object);
            }
        }
    }

    pub(crate) fn objects(&self) -> &[&'a Value] {
        &self.objects
    }

    pub(crate) fn of_kind(&self, group: &'static str, kind: &'static str) -> &[&'a Value] {
        self.by_kind
            .get(&(group, kind))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub(crate) fn pods(&self) -> &[&'a Value] {
        self.of_kind("", "Pod")
    }

    pub(crate) fn get(
        &self,
        group: &str,
        kind: &str,
        namespace: &str,
        name: &str,
    ) -> Option<&'a Value> {
        self.by_key.get(&(group, kind, namespace, name)).copied()
    }

    /// Returns whether an object certainly does not exist.
    pub(crate) fn is_missing(&self, group: &str, kind: &str, namespace: &str, name: &str) -> bool {
        self.is_complete(group, kind) && self.get(group, kind, namespace, name).is_none()
    }

    pub(crate) fn is_complete(&self, group: &str, kind: &str) -> bool {
        self.complete.contains(&(group, kind))
    }

    /// Returns the pods that a selector matches. An empty selector matches all pods
    /// of the namespace.
    pub(crate) fn pods_matching(&self, namespace: &str, selector: &Selector) -> Vec<&'a Value> {
        // The rarest label leaves the fewest pods to check.
        let candidates = selector
            .labels
            .iter()
            .map(|(key, value)| self.pods_by_label.get(&(namespace, *key, *value)))
            .min_by_key(|pods| pods.map_or(0, Vec::len))
            .unwrap_or_else(|| self.pods_by_namespace.get(namespace));
        candidates
            .into_iter()
            .flatten()
            .filter(|pod| selector.matches(&pod["metadata"]["labels"]))
            .copied()
            .collect()
    }

    /// Returns the objects that an object controls.
    pub(crate) fn controlled_by(&self, owner: &'a Value) -> &[&'a Value] {
        self.controlled
            .get(&(
                group(owner),
                text(&owner["kind"]),
                namespace(owner),
                name(owner),
            ))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Returns the pods of a workload, also through a ReplicaSet or a Job.
    pub(crate) fn pods_of(&self, workload: &'a Value) -> Vec<&'a Value> {
        let mut pods = Vec::new();
        let mut level = self.controlled_by(workload).to_vec();
        for _ in 0..MAX_OWNER_LEVELS {
            let (found, others): (Vec<_>, Vec<_>) = level
                .into_iter()
                .partition(|object| object["kind"] == "Pod");
            pods.extend(found);
            level = others
                .into_iter()
                .flat_map(|object| self.controlled_by(object))
                .copied()
                .collect();
            if level.is_empty() {
                break;
            }
        }
        pods
    }

    /// Returns the events of an object. The latest is first.
    pub(crate) fn events(&self, object: &'a Value) -> impl Iterator<Item = &Event<'a>> {
        let key = (text(&object["kind"]), namespace(object), name(object));
        self.events
            .get(&key)
            .into_iter()
            .flatten()
            .filter(move |event| event.is_about(object))
    }

    /// Returns the workload that a person created, such as the Deployment of a pod.
    ///
    /// The search ends at a workload, although an operator can own the workload.
    pub(crate) fn workload_of(&self, object: &'a Value) -> Option<ObjectRef> {
        let mut current = ObjectRef::of(object)?;
        let mut object = Some(object);
        for _ in 0..MAX_OWNER_LEVELS {
            let is_part = matches!(
                current.kind.as_str(),
                "Pod" | "ReplicaSet" | "ReplicationController" | "Job"
            );
            let owner = object.filter(|_| is_part).and_then(controller);
            let Some(owner) = owner else {
                break;
            };
            let kind = text(&owner["kind"]);
            // The kubelet owns the pods that come from files on its node.
            if kind.is_empty() || kind == "Node" {
                break;
            }
            current = ObjectRef {
                group: group_of_version(text(&owner["apiVersion"])).to_owned(),
                kind: kind.to_owned(),
                namespace: current.namespace,
                name: text(&owner["name"]).to_owned(),
            };
            object = self.find(&current);
        }
        Some(current)
    }

    pub(crate) fn find(&self, reference: &ObjectRef) -> Option<&'a Value> {
        self.get(
            &reference.group,
            &reference.kind,
            reference.namespace.as_deref().unwrap_or_default(),
            &reference.name,
        )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn owned(
        api_version: &str,
        kind: &str,
        name: &str,
        owner: Option<(&str, &str, &str)>,
    ) -> Value {
        let owners: Vec<Value> = owner
            .map(|(version, kind, name)| {
                json!({"apiVersion": version, "kind": kind, "name": name, "controller": true})
            })
            .into_iter()
            .collect();
        json!({
            "apiVersion": api_version,
            "kind": kind,
            "metadata": {"namespace": "shop", "name": name, "ownerReferences": owners},
        })
    }

    #[test]
    fn a_pod_belongs_to_the_workload_at_the_top() {
        let objects = [
            owned(
                "v1",
                "Pod",
                "api-1-a",
                Some(("apps/v1", "ReplicaSet", "api-1")),
            ),
            owned(
                "apps/v1",
                "ReplicaSet",
                "api-1",
                Some(("apps/v1", "Deployment", "api")),
            ),
            owned(
                "apps/v1",
                "Deployment",
                "api",
                Some(("example.com/v1", "Shop", "main")),
            ),
            owned(
                "v1",
                "Pod",
                "lost",
                Some(("apps/v1", "ReplicaSet", "other")),
            ),
            owned("v1", "Pod", "proxy", Some(("v1", "Node", "node-1"))),
            owned("v1", "Pod", "circle", Some(("v1", "Pod", "circle"))),
        ];
        let snapshot = Snapshot::new(&objects);
        for (index, expected) in [
            (0, ObjectRef::new("apps", "Deployment", "shop", "api")),
            (3, ObjectRef::new("apps", "ReplicaSet", "shop", "other")),
            (4, ObjectRef::new("", "Pod", "shop", "proxy")),
            (5, ObjectRef::new("", "Pod", "shop", "circle")),
        ] {
            assert_eq!(snapshot.workload_of(&objects[index]), Some(expected));
        }
        let pods = snapshot.pods_of(&objects[2]);
        assert_eq!(pods, [&objects[0]]);
    }

    #[test]
    fn only_a_complete_kind_can_miss_an_object() {
        let snapshot = Snapshot::new([]);
        assert!(!snapshot.is_missing("", "Secret", "shop", "a"));
        let snapshot = snapshot.with_complete_kinds([("", "Secret")]);
        assert!(snapshot.is_missing("", "Secret", "shop", "a"));
        assert!(!snapshot.is_missing("", "ConfigMap", "shop", "a"));
    }

    #[test]
    fn a_selector_stays_in_its_namespace() {
        let pod = |namespace: &str, name: &str, app: &str| {
            json!({
                "apiVersion": "v1",
                "kind": "Pod",
                "metadata": {"namespace": namespace, "name": name, "labels": {"app": app}},
            })
        };
        let objects = [
            pod("shop", "a", "api"),
            pod("shop", "b", "web"),
            pod("test", "c", "api"),
        ];
        let snapshot = Snapshot::new(&objects);
        let labels = json!({"app": "api"});
        let selector = Selector::from_labels(&labels);
        assert_eq!(snapshot.pods_matching("shop", &selector), [&objects[0]]);
        assert_eq!(snapshot.pods_matching("other", &selector).len(), 0);
        let all = Selector::default();
        assert_eq!(snapshot.pods_matching("shop", &all).len(), 2);
    }
}

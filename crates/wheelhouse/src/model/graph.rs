//! The objects around one object, in the order in which requests flow.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use wheelhouse_insight::{ObjectRef, Relation, RelationKind, Target};

/// The number of places in a layer. The last place names the number of the others.
pub const LAYER_LIMIT: usize = 3;

/// The part of an application that an object belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Layer {
    Entry,
    Service,
    Workload,
    Replicas,
    Pod,
    Setting,
    Node,
}

impl Layer {
    fn of(object: &ObjectRef) -> Self {
        match object.kind.as_str() {
            "Ingress" => Self::Entry,
            "Service" | "HorizontalPodAutoscaler" => Self::Service,
            "ReplicaSet" | "Job" => Self::Replicas,
            "Pod" => Self::Pod,
            "ConfigMap"
            | "Secret"
            | "PersistentVolumeClaim"
            | "PersistentVolume"
            | "StorageClass"
            | "ServiceAccount" => Self::Setting,
            "Node" => Self::Node,
            _ => Self::Workload,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Entry => "Entry",
            Self::Service => "Services",
            Self::Workload => "Workloads",
            Self::Replicas => "Replica sets",
            Self::Pod => "Pods",
            Self::Setting => "Settings",
            Self::Node => "Nodes",
        }
    }
}

/// An object in the picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub object: ObjectRef,
    pub is_missing: bool,
}

/// A layer of the picture from the top to the bottom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub layer: Layer,
    pub nodes: Vec<Node>,
    /// The number of objects without a place in the picture.
    pub hidden: usize,
}

/// The objects around an object with the lines between them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Graph {
    pub rows: Vec<Row>,
    /// The upper and the lower end of each line.
    pub lines: Vec<(ObjectRef, ObjectRef)>,
}

/// Returns the objects that lead to `center`, and those that it leads to.
pub fn graph(center: &ObjectRef, relations: &[Relation]) -> Graph {
    let mut down: BTreeMap<&ObjectRef, Vec<&Relation>> = BTreeMap::new();
    let mut up: BTreeMap<&ObjectRef, Vec<&Relation>> = BTreeMap::new();
    for relation in relations {
        // All pods of a node have no relation to each other, except for the node.
        if relation.kind == RelationKind::RunsOn && relation.from != *center {
            continue;
        }
        down.entry(&relation.from).or_default().push(relation);
        up.entry(&relation.to).or_default().push(relation);
    }
    let mut missing: BTreeSet<&ObjectRef> = BTreeSet::new();
    let mut found: BTreeSet<&ObjectRef> = BTreeSet::from([center]);
    let mut lines: BTreeSet<(&ObjectRef, &ObjectRef)> = BTreeSet::new();
    let sides = [(&down, true), (&up, false)];
    for (side, is_down) in sides {
        let mut waiting = VecDeque::from([center]);
        let mut seen = BTreeSet::from([center]);
        while let Some(object) = waiting.pop_front() {
            for relation in side.get(object).into_iter().flatten() {
                let next = if is_down {
                    &relation.to
                } else {
                    &relation.from
                };
                if relation.target == Target::Missing {
                    missing.insert(&relation.to);
                }
                lines.insert((&relation.from, &relation.to));
                found.insert(next);
                if seen.insert(next) {
                    waiting.push_back(next);
                }
            }
        }
    }
    // Old replica sets have no pods, and nobody looks for them.
    let is_old = |object: &ObjectRef| {
        object != center
            && object.kind == "ReplicaSet"
            && !down
                .get(object)
                .into_iter()
                .flatten()
                .any(|relation| relation.kind == RelationKind::Owns)
    };
    let mut layers: BTreeMap<Layer, Vec<&ObjectRef>> = BTreeMap::new();
    for object in found.into_iter().filter(|object| !is_old(object)) {
        layers.entry(Layer::of(object)).or_default().push(object);
    }
    let rows: Vec<Row> = layers
        .into_iter()
        .map(|(layer, mut objects)| {
            // The object itself and the missing ones always have a place.
            objects.sort_by_key(|object| (*object != center, !missing.contains(object)));
            let shown = if objects.len() > LAYER_LIMIT {
                LAYER_LIMIT - 1
            } else {
                objects.len()
            };
            let hidden = objects.split_off(shown).len();
            let nodes = objects.into_iter().map(|object| Node {
                object: object.clone(),
                is_missing: missing.contains(object),
            });
            Row {
                layer,
                nodes: nodes.collect(),
                hidden,
            }
        })
        .collect();
    let is_visible = |object: &ObjectRef| {
        let mut nodes = rows.iter().flat_map(|row| &row.nodes);
        nodes.any(|node| node.object == *object)
    };
    let lines = lines
        .into_iter()
        .filter(|(from, to)| is_visible(from) && is_visible(to))
        .map(|(from, to)| (from.clone(), to.clone()))
        .collect();
    Graph { rows, lines }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(kind: &str, name: &str) -> ObjectRef {
        ObjectRef::new("", kind, "shop", name)
    }

    fn relation(from: &ObjectRef, kind: RelationKind, to: &ObjectRef, target: Target) -> Relation {
        Relation {
            from: from.clone(),
            kind,
            to: to.clone(),
            target,
            is_optional: false,
        }
    }

    #[test]
    fn the_layers_follow_the_requests() {
        let (ingress, service) = (object("Ingress", "web"), object("Service", "web"));
        let (deployment, set) = (object("Deployment", "web"), object("ReplicaSet", "web-1"));
        let old = object("ReplicaSet", "web-0");
        let (settings, node) = (object("ConfigMap", "web"), object("Node", "a"));
        let found = Target::Found;
        let mut relations = vec![
            relation(&ingress, RelationKind::RoutesTo, &service, found),
            relation(&deployment, RelationKind::Owns, &set, found),
            relation(&deployment, RelationKind::Owns, &old, found),
        ];
        for index in 0..5 {
            let pod = object("Pod", &format!("web-1-{index}"));
            relations.extend([
                relation(&service, RelationKind::Selects, &pod, found),
                relation(&set, RelationKind::Owns, &pod, found),
                relation(&pod, RelationKind::Uses, &settings, Target::Missing),
                relation(&pod, RelationKind::RunsOn, &node, found),
            ]);
        }
        let layers =
            |graph: &Graph| -> Vec<Layer> { graph.rows.iter().map(|row| row.layer).collect() };

        let from_ingress = graph(&ingress, &relations);
        assert_eq!(
            layers(&from_ingress),
            [Layer::Entry, Layer::Service, Layer::Pod, Layer::Setting]
        );
        assert_eq!(from_ingress.rows[2].nodes.len(), 2);
        assert_eq!(from_ingress.rows[2].hidden, 3);
        assert!(from_ingress.rows[3].nodes[0].is_missing);

        let from_deployment = graph(&deployment, &relations);
        // The old replica set without pods is not in the picture.
        assert_eq!(from_deployment.rows[1].nodes.len(), 1);

        let from_pod = graph(&object("Pod", "web-1-4"), &relations);
        assert_eq!(
            layers(&from_pod),
            [
                Layer::Entry,
                Layer::Service,
                Layer::Workload,
                Layer::Replicas,
                Layer::Pod,
                Layer::Setting,
                Layer::Node
            ]
        );
        assert_eq!(from_pod.rows[4].nodes.len(), 1);
    }
}

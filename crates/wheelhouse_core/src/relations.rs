//! Finds the events and the relatives of an object.

use std::collections::{HashMap, HashSet, VecDeque};

use futures_util::{StreamExt as _, stream};
use jiff::Timestamp;
use serde_json::Value;

use crate::{
    Error,
    connection::Connection,
    discovery::discover,
    object::{Object, read_time},
    resource::{ObjectRef, ResourceType, find_type, split_api_version},
    watch::{Namespaces, Objects, Query, list},
};

/// The namespace of the events of objects without a namespace.
const DEFAULT_NAMESPACE: &str = "default";
/// The number of types that the crate reads at the same time.
const PARALLEL_LISTS: usize = 8;

/// Something that a program of the cluster reported about an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// Whether the event describes a problem.
    pub is_warning: bool,
    /// The short name, such as `BackOff`.
    pub reason: String,
    /// The explanation.
    pub message: String,
    /// The program that reported the event.
    pub source: String,
    /// The number of repetitions.
    pub count: u64,
    /// The first time.
    pub first_at: Option<Timestamp>,
    /// The last time.
    pub last_at: Option<Timestamp>,
}

impl Event {
    fn read(event: &Object) -> Self {
        let event = event.json();
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        // Old programs write the first group of fields, and new ones the second.
        let count = event["count"].as_u64();
        let series = &event["series"];
        let time = |fields: [&Value; 3]| fields.into_iter().find_map(read_time);
        let source = [&event["source"]["component"], &event["reportingComponent"]];
        Self {
            is_warning: event["type"] == "Warning",
            reason: text(&event["reason"]),
            message: text(&event["message"]),
            source: source
                .into_iter()
                .map(text)
                .find(|source| !source.is_empty())
                .unwrap_or_default(),
            count: count.or_else(|| series["count"].as_u64()).unwrap_or(1),
            first_at: time([
                &event["firstTimestamp"],
                &event["eventTime"],
                &event["metadata"]["creationTimestamp"],
            ]),
            last_at: time([
                &event["lastTimestamp"],
                &series["lastObservedTime"],
                &event["eventTime"],
            ]),
        }
    }
}

impl Query {
    /// Selects the events of an object. Use the query with
    /// [`ResourceType::events`] to follow them.
    pub fn events_of(object: &Object) -> Self {
        let mut fields = format!(
            "involvedObject.kind={},involvedObject.name={}",
            object.kind(),
            object.name()
        );
        // The events of a node contain its name instead of its identifier.
        if object.namespace().is_some() {
            fields = format!("{fields},involvedObject.uid={}", object.uid());
        }
        Self::namespace(object.namespace().unwrap_or(DEFAULT_NAMESPACE)).with_fields(fields)
    }
}

/// Reads the events of an object. The newest one is first.
pub(crate) async fn events(connection: &Connection, object: &Object) -> Result<Vec<Event>, Error> {
    let resource = ResourceType::events();
    let format = Objects::of(&resource);
    let events = list(connection, &format, &resource, &Query::events_of(object)).await?;
    let mut events: Vec<Event> = events.iter().map(Event::read).collect();
    events.sort_by_key(|event| std::cmp::Reverse(event.last_at));
    Ok(events)
}

/// Finds the objects that an object belongs to. The nearest one is first.
pub(crate) async fn owners(
    connection: &Connection,
    object: &Object,
) -> Result<Vec<ObjectRef>, Error> {
    let mut waiting = VecDeque::from(object.owners());
    if waiting.is_empty() {
        return Ok(Vec::new());
    }
    let resources = discover(connection).await?;
    let mut known = HashSet::new();
    let mut owners = Vec::new();
    while let Some(owner) = waiting.pop_front() {
        let Ok(found) = find_type(&resources, &owner.api_version, &owner.kind) else {
            continue;
        };
        if !known.insert(owner.uid.clone()) {
            continue;
        }
        let reference = ObjectRef::new(found.resource.clone(), object.namespace(), &owner.name);
        match connection.object(&reference).await {
            Ok(owner_object) if owner_object.uid() == owner.uid => {
                waiting.extend(owner_object.owners());
                owners.push(reference);
            }
            // The owner no longer exists.
            Ok(_) | Err(Error::NotFound(_)) => {}
            Err(Error::Forbidden(_)) => owners.push(reference),
            Err(error) => return Err(error),
        }
    }
    Ok(owners)
}

/// An object that belongs to another one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relative {
    /// The object.
    pub object: ObjectRef,
    /// The time of its creation.
    pub created_at: Option<Timestamp>,
    /// The objects that belong to this object.
    pub children: Vec<Relative>,
}

/// The objects that belong to an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relatives {
    /// The objects.
    pub children: Vec<Relative>,
    /// The types that the user cannot read. They can contain more objects.
    pub unreadable: Vec<ResourceType>,
}

/// Finds the objects that belong to an object.
pub(crate) async fn relatives(
    connection: &Connection,
    object: &Object,
) -> Result<Relatives, Error> {
    let types = match known_types(object) {
        Some(types) => types,
        None => all_types(connection, object).await?,
    };
    // An owner with a namespace can own only objects of the same namespace.
    let query = Query {
        namespaces: object.namespace().map_or(Namespaces::All, |namespace| {
            Namespaces::Some(vec![namespace.to_owned()])
        }),
        ..Query::default()
    };
    let lists = stream::iter(types)
        .map(|resource| async {
            let format = Objects::metadata_of(&resource);
            let result = list(connection, &format, &resource, &query).await;
            (resource, result)
        })
        .buffered(PARALLEL_LISTS)
        .collect::<Vec<_>>()
        .await;
    let mut unreadable = Vec::new();
    let mut by_owner: HashMap<String, Vec<(ResourceType, Object)>> = HashMap::new();
    for (resource, result) in lists {
        match result {
            Ok(objects) => {
                for object in objects {
                    for owner in object.owners() {
                        let children = by_owner.entry(owner.uid).or_default();
                        children.push((resource.clone(), object.clone()));
                    }
                }
            }
            Err(Error::Forbidden(_) | Error::NotFound(_) | Error::Rejected { .. }) => {
                unreadable.push(resource);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(Relatives {
        children: children_of(object.uid(), &mut by_owner),
        unreadable,
    })
}

fn children_of(
    uid: &str,
    by_owner: &mut HashMap<String, Vec<(ResourceType, Object)>>,
) -> Vec<Relative> {
    // The removal ends a cycle of owners.
    let children = by_owner.remove(uid).into_iter().flatten();
    children
        .map(|(resource, object)| Relative {
            created_at: object.created_at(),
            children: children_of(object.uid(), by_owner),
            object: ObjectRef::new(resource, object.namespace(), object.name()),
        })
        .collect()
}

/// Returns the types that a built-in type can own. A search in all types is slow.
fn known_types(object: &Object) -> Option<Vec<ResourceType>> {
    let (group, _) = split_api_version(object.api_version());
    let types = match (group, object.kind()) {
        ("apps", "Deployment") => vec![ResourceType::replica_sets(), ResourceType::pods()],
        ("apps", "ReplicaSet") | ("batch", "Job") | ("", "ReplicationController") => {
            vec![ResourceType::pods()]
        }
        ("apps", "StatefulSet") => vec![
            ResourceType::pods(),
            ResourceType::controller_revisions(),
            volume_claims(),
        ],
        ("apps", "DaemonSet") => vec![ResourceType::pods(), ResourceType::controller_revisions()],
        ("batch", "CronJob") => vec![ResourceType::jobs(), ResourceType::pods()],
        ("", "Pod") => vec![volume_claims()],
        ("", "Service") => vec![ResourceType::namespaced(
            "discovery.k8s.io",
            "v1",
            "EndpointSlice",
            "endpointslices",
        )],
        ("", "Node" | "Namespace" | "ConfigMap" | "Secret" | "ServiceAccount" | "Event") => {
            Vec::new()
        }
        _ => return None,
    };
    Some(types)
}

fn volume_claims() -> ResourceType {
    ResourceType::namespaced("", "v1", "PersistentVolumeClaim", "persistentvolumeclaims")
}

/// Returns all types that the object can own.
async fn all_types(connection: &Connection, object: &Object) -> Result<Vec<ResourceType>, Error> {
    let resources = discover(connection).await?;
    let types = resources.into_iter().filter(|resource| {
        let is_event = resource.resource.kind == "Event";
        // Measured values have no owners, and no other type lacks a watch.
        resource.supports("list")
            && resource.supports("watch")
            && !is_event
            && (object.namespace().is_none() || resource.resource.is_namespaced)
    });
    Ok(types.map(|resource| resource.resource).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn event(content: Value) -> Event {
        let mut event = json!({"apiVersion": "v1", "kind": "Event", "metadata": {
            "name": "a", "creationTimestamp": "2026-01-01T00:00:00Z",
        }});
        for (name, value) in content.as_object().unwrap() {
            event[name] = value.clone();
        }
        Event::read(&Object::new(event).unwrap())
    }

    #[test]
    fn reads_both_forms_of_events() {
        let old = event(json!({
            "type": "Warning", "reason": "BackOff", "message": "restarting", "count": 7,
            "source": {"component": "kubelet"}, "reportingComponent": "kubelet",
            "firstTimestamp": "2026-01-01T01:00:00Z", "lastTimestamp": "2026-01-01T02:00:00Z",
        }));
        assert!(old.is_warning);
        assert_eq!((old.count, &*old.source), (7, "kubelet"));
        assert_eq!(old.last_at, "2026-01-01T02:00:00Z".parse().ok());
        let new = event(json!({
            "type": "Normal", "reason": "Scheduled", "source": {},
            "reportingComponent": "default-scheduler",
            "firstTimestamp": null, "lastTimestamp": null,
            "eventTime": "2026-01-01T03:00:00.123456Z",
            "series": {"count": 3, "lastObservedTime": "2026-01-01T04:00:00Z"},
        }));
        assert_eq!((new.count, &*new.source), (3, "default-scheduler"));
        assert_eq!(new.first_at, "2026-01-01T03:00:00.123456Z".parse().ok());
        assert_eq!(new.last_at, "2026-01-01T04:00:00Z".parse().ok());
    }

    #[test]
    fn a_cycle_of_owners_ends() {
        let pods = ResourceType::pods();
        let object = |name: &str, owner: &str| {
            let object = json!({"apiVersion": "v1", "kind": "Pod", "metadata": {
                "name": name, "uid": name, "namespace": "a",
                "ownerReferences": [{"uid": owner, "name": owner, "kind": "Pod"}],
            }});
            (pods.clone(), Object::new(object).unwrap())
        };
        let mut by_owner = HashMap::from([
            ("a".to_owned(), vec![object("b", "a")]),
            ("b".to_owned(), vec![object("a", "b")]),
        ]);
        let children = children_of("a", &mut by_owner);
        assert_eq!(children[0].object.name(), "b");
        assert_eq!(children[0].children[0].object.name(), "a");
        assert_eq!(children[0].children[0].children, []);
    }
}

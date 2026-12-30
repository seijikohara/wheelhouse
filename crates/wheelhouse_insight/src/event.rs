//! The events that the parts of a cluster report about objects.

use jiff::Timestamp;
use serde_json::Value;

use crate::object::{name, namespace, text, time};

/// An event in one of the two API groups.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Event<'a> {
    pub reason: &'a str,
    pub message: &'a str,
    /// The number of times that the event happened.
    pub count: u64,
    pub last_seen: Option<Timestamp>,
    /// The object of the event.
    object: &'a Value,
}

impl<'a> Event<'a> {
    pub fn new(event: &'a Value) -> Self {
        // The group `events.k8s.io` uses other names for the same fields.
        let first = |fields: [&'a Value; 2]| fields.into_iter().find(|field| !field.is_null());
        let object = first([&event["involvedObject"], &event["regarding"]]).unwrap_or(event);
        let series = &event["series"];
        let count = [&series["count"], &event["count"], &event["deprecatedCount"]]
            .into_iter()
            .find_map(Value::as_u64);
        let last_seen = [
            &series["lastObservedTime"],
            &event["lastTimestamp"],
            &event["deprecatedLastTimestamp"],
            &event["eventTime"],
            &event["metadata"]["creationTimestamp"],
        ]
        .into_iter()
        .find_map(time);
        Self {
            reason: text(&event["reason"]),
            message: first([&event["message"], &event["note"]]).map_or("", text),
            count: count.unwrap_or(1).max(1),
            last_seen,
            object,
        }
    }

    /// Returns the kind, the namespace, and the name of the object.
    pub fn target(&self) -> (&'a str, &'a str, &'a str) {
        let object = self.object;
        (
            text(&object["kind"]),
            text(&object["namespace"]),
            text(&object["name"]),
        )
    }

    /// Returns whether the event belongs to the object, and not to an earlier
    /// object with the same name.
    pub fn is_about(&self, object: &Value) -> bool {
        let (expected, actual) = (&self.object["uid"], &object["metadata"]["uid"]);
        (expected.is_null() || actual.is_null() || expected == actual)
            // An event about a node has no namespace.
            && self.target() == (text(&object["kind"]), namespace(object), name(object))
    }

    /// Returns whether the event is about a container of a pod. An event without a
    /// container can be about each container.
    pub fn is_about_container(&self, container: &str) -> bool {
        // The path has the form `spec.containers{name}`.
        text(&self.object["fieldPath"])
            .split_once('{')
            .is_none_or(|(_, name)| name.strip_suffix('}') == Some(container))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn both_api_groups_give_the_same_event() {
        let old = json!({
            "involvedObject": {"kind": "Pod", "namespace": "shop", "name": "api", "uid": "1"},
            "reason": "Unhealthy",
            "message": "Readiness probe failed",
            "count": 7,
            "lastTimestamp": "2026-12-30T12:00:00Z",
            "eventTime": null,
        });
        let new = json!({
            "regarding": {"kind": "Pod", "namespace": "shop", "name": "api", "uid": "1"},
            "reason": "Unhealthy",
            "note": "Readiness probe failed",
            "series": {"count": 7, "lastObservedTime": "2026-12-30T12:00:00.000000Z"},
            "eventTime": "2026-12-30T11:00:00.000000Z",
        });
        let pod = |uid: &str| json!({"kind": "Pod", "metadata": {"namespace": "shop", "name": "api", "uid": uid}});
        for event in [&old, &new] {
            let event = Event::new(event);
            assert_eq!(event.reason, "Unhealthy");
            assert_eq!(event.message, "Readiness probe failed");
            assert_eq!(event.count, 7);
            assert_eq!(event.last_seen, "2026-12-30T12:00:00Z".parse().ok());
            assert!(event.is_about(&pod("1")));
            assert!(!event.is_about(&pod("2")));
        }
    }

    #[test]
    fn the_path_names_the_container() {
        let object = json!({"involvedObject": {"fieldPath": "spec.containers{app}"}});
        assert!(Event::new(&object).is_about_container("app"));
        assert!(!Event::new(&object).is_about_container("ap"));
        assert!(Event::new(&json!({})).is_about_container("app"));
    }
}

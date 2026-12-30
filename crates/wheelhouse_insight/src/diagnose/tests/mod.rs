//! Each explanation has examples that match, and examples that do not match.

mod containers;
mod images;
mod jobs;
mod network;
mod nodes;
mod others;
mod pods;
mod scheduling;
mod storage;
mod workloads;

use serde_json::{Value, json};

use super::*;
use crate::{DIAGNOSED_KINDS, Evidence, Problem};

/// The time of all tests.
const NOW: &str = "2026-12-30T12:00:00Z";

/// A time that is long ago for all patience of the diagnosis.
const LONG_AGO: &str = "2026-12-30T09:00:00Z";

/// A time a few seconds ago.
const JUST_NOW: &str = "2026-12-30T11:59:50Z";

/// Some minutes ago, so that events are still valid.
const RECENTLY: &str = "2026-12-30T11:55:00Z";

/// Creates an object in the namespace `shop`.
fn object(version: &str, kind: &str, name: &str, rest: Value) -> Value {
    let mut object = json!({
        "apiVersion": version,
        "kind": kind,
        "metadata": {"namespace": "shop", "name": name, "creationTimestamp": LONG_AGO},
    });
    merge(&mut object, rest);
    object
}

/// Creates an object of the whole cluster.
fn global(version: &str, kind: &str, name: &str, rest: Value) -> Value {
    let mut object = object(version, kind, name, rest);
    object["metadata"]
        .as_object_mut()
        .unwrap()
        .remove("namespace");
    object
}

/// Adds the fields of a map to another one, at all levels.
fn merge(target: &mut Value, source: Value) {
    match (target, source) {
        (Value::Object(target), Value::Object(source)) => {
            for (key, value) in source {
                merge(target.entry(key).or_insert(Value::Null), value);
            }
        }
        (target, source) => *target = source,
    }
}

/// Adds changes to an object.
fn with(mut object: Value, changes: Value) -> Value {
    merge(&mut object, changes);
    object
}

fn controlled_by(object: Value, version: &str, kind: &str, name: &str) -> Value {
    let owner = json!({"apiVersion": version, "kind": kind, "name": name, "controller": true});
    with(object, json!({"metadata": {"ownerReferences": [owner]}}))
}

/// Creates the Deployment `api` with its ReplicaSet.
fn deployment() -> Vec<Value> {
    let template = json!({"metadata": {"labels": {"app": "api"}}});
    vec![
        object(
            "apps/v1",
            "Deployment",
            "api",
            json!({
                "spec": {"replicas": 1, "template": template},
                "status": {"replicas": 1},
            }),
        ),
        controlled_by(
            object("apps/v1", "ReplicaSet", "api-1", json!({})),
            "apps/v1",
            "Deployment",
            "api",
        ),
    ]
}

/// Creates a healthy pod of the Deployment `api`.
fn pod(name: &str) -> Value {
    let pod = object(
        "v1",
        "Pod",
        name,
        json!({
            "metadata": {"labels": {"app": "api"}},
            "spec": {
                "nodeName": "node-1",
                "restartPolicy": "Always",
                "containers": [{"name": "app", "image": "shop/api:1"}],
            },
            "status": {
                "phase": "Running",
                "startTime": LONG_AGO,
                "conditions": [
                    {"type": "PodScheduled", "status": "True", "lastTransitionTime": LONG_AGO},
                    {"type": "Ready", "status": "True", "lastTransitionTime": LONG_AGO},
                ],
                "containerStatuses": [{
                    "name": "app",
                    "ready": true,
                    "started": true,
                    "restartCount": 0,
                    "state": {"running": {"startedAt": LONG_AGO}},
                }],
            },
        }),
    );
    controlled_by(pod, "apps/v1", "ReplicaSet", "api-1")
}

/// Creates a pod of the Deployment `api` that is not ready. The changes apply to the
/// status of its container.
fn broken_pod(name: &str, status: Value) -> Value {
    let mut pod = pod(name);
    pod["status"]["conditions"][1]["status"] = "False".into();
    let container = &mut pod["status"]["containerStatuses"][0];
    container["ready"] = false.into();
    container["state"] = Value::Null;
    merge(container, status);
    pod
}

/// Creates a pod whose container waits for the given reason.
fn waiting_pod(name: &str, reason: &str, message: &str) -> Value {
    let waiting = json!({"reason": reason, "message": message});
    let pod = broken_pod(
        name,
        json!({"started": false, "state": {"waiting": waiting}}),
    );
    with(pod, json!({"status": {"phase": "Pending"}}))
}

fn event(object: &Value, reason: &str, message: &str, time: &str) -> Value {
    let name = format!("{}.{reason}", object["metadata"]["name"]);
    json!({
        "apiVersion": "v1",
        "kind": "Event",
        "metadata": {"namespace": "shop", "name": name},
        "involvedObject": {
            "kind": object["kind"],
            "namespace": object["metadata"]["namespace"],
            "name": object["metadata"]["name"],
        },
        "reason": reason,
        "message": message,
        "count": 3,
        "lastTimestamp": time,
    })
}

/// Diagnoses a cluster of which the user may read everything.
fn findings(objects: &[Value]) -> Vec<Finding> {
    let snapshot = Snapshot::new(objects).with_complete_kinds(DIAGNOSED_KINDS);
    let findings = diagnose(&snapshot, NOW.parse().unwrap());
    for finding in &findings {
        check_style(finding);
    }
    let mut keys: Vec<&str> = findings
        .iter()
        .map(|finding| finding.key.as_str())
        .collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), findings.len(), "the keys are not unique");
    findings
}

/// Diagnoses the Deployment `api` with other objects.
fn findings_of(others: impl IntoIterator<Item = Value>) -> Vec<Finding> {
    let mut objects = deployment();
    objects.extend(others);
    findings(&objects)
}

fn only(findings: Vec<Finding>) -> Finding {
    let [finding] = <[Finding; 1]>::try_from(findings)
        .unwrap_or_else(|findings| panic!("expected one finding: {findings:#?}"));
    finding
}

fn assert_healthy(findings: &[Finding]) {
    assert!(findings.is_empty(), "expected no findings: {findings:#?}");
}

/// Checks the rules for texts that a user reads.
fn check_style(finding: &Finding) {
    let Finding {
        title,
        explanation,
        next_steps,
        evidence,
        ..
    } = finding;
    assert!(
        !title.contains('\n') && !title.ends_with('.') && title.chars().count() <= 100,
        "{title}"
    );
    let sentences = |text: &str| {
        let characters: Vec<char> = text.chars().collect();
        let ends = characters
            .windows(3)
            .filter(|window| window[..2] == ['.', ' '] && window[2].is_uppercase())
            .count();
        ends + 1
    };
    assert!((1..=3).contains(&sentences(explanation)), "{explanation}");
    assert!(
        (1..=3).contains(&next_steps.len()),
        "{title}: {next_steps:#?}"
    );
    for text in std::iter::once(explanation).chain(next_steps.iter().map(|step| &step.text)) {
        assert!(text.ends_with('.') && !text.ends_with(".."), "{text}");
        assert!(!text.contains("  ") && !text.contains("``"), "{text}");
        assert!(
            text.starts_with(|first: char| first.is_uppercase() || first == '`'),
            "{text}"
        );
    }
    assert!(!evidence.is_empty(), "{title} has no evidence");
}

fn has_field(finding: &Finding, end: &str, expected: &str) -> bool {
    finding.evidence.iter().any(|evidence| match evidence {
        Evidence::Field { path, value, .. } => path.ends_with(end) && value == expected,
        Evidence::Event { .. } => false,
    })
}

fn has_event(finding: &Finding, expected: &str) -> bool {
    finding.evidence.iter().any(|evidence| match evidence {
        Evidence::Event { reason, .. } => reason == expected,
        Evidence::Field { .. } => false,
    })
}

fn steps(finding: &Finding) -> String {
    let steps: Vec<&str> = finding
        .next_steps
        .iter()
        .map(|step| step.text.as_str())
        .collect();
    steps.join("\n")
}

fn names(objects: &[ObjectRef]) -> Vec<&str> {
    objects.iter().map(|object| object.name.as_str()).collect()
}

#[test]
fn a_quote_is_short_and_has_one_line() {
    assert_eq!(quote(" first.\nsecond"), "first");
    let long = quote(&"ä".repeat(500));
    assert_eq!(long.chars().count(), MAX_QUOTED_CHARACTERS + 1);
    assert_eq!(quote(""), "");
}

#[test]
fn a_name_in_a_message_has_quotation_marks() {
    let message = r#"MountVolume failed for volume "a" : secret "b" not found"#;
    assert_eq!(quoted_after(message, "secret"), Some("b"));
    assert_eq!(quoted_after(message, "configmap"), None);
    assert_eq!(quoted_after("secret \"b", "secret"), None);
}

#[test]
fn a_list_reads_as_a_sentence() {
    assert_eq!(list::<&str>(&[]), "");
    assert_eq!(list(&["a"]), "a");
    assert_eq!(list(&["a", "b"]), "a and b");
    assert_eq!(list(&["a", "b", "c"]), "a, b, and c");
}

#[test]
fn the_most_urgent_finding_is_first() {
    let findings = findings_of([
        global(
            "v1",
            "Node",
            "node-1",
            json!({"status": {"conditions": [{"type": "DiskPressure", "status": "True"}]}}),
        ),
        waiting_pod("api-1-a", "ErrImagePull", "not found"),
    ]);
    let order: Vec<_> = findings
        .iter()
        .map(|finding| (finding.severity, finding.problem))
        .collect();
    assert_eq!(
        order,
        [
            (Severity::Critical, Problem::ImagePull),
            (Severity::Warning, Problem::NodePressure),
        ]
    );
}

#[test]
fn broken_objects_do_not_stop_the_diagnosis() {
    // Each value replaces each part of a pod, a Service, and the other kinds.
    let odd = [
        json!(null),
        json!(1),
        json!("text"),
        json!([null, 1, {}, []]),
        json!({"a": null}),
    ];
    let kinds = DIAGNOSED_KINDS.iter().map(|(group, kind)| {
        let version = if group.is_empty() {
            "v1".to_owned()
        } else {
            format!("{group}/v1")
        };
        (version, *kind)
    });
    let mut objects = odd.to_vec();
    for (version, kind) in kinds {
        for value in &odd {
            objects.push(json!({
                "apiVersion": version,
                "kind": kind,
                "metadata": {"name": "a", "ownerReferences": value, "finalizers": value,
                             "labels": value, "deletionTimestamp": value},
                "spec": value,
                "status": value,
                "involvedObject": value,
                "data": value,
                "type": "kubernetes.io/tls",
            }));
            objects.push(json!({
                "apiVersion": version,
                "kind": kind,
                "metadata": {"namespace": "shop", "name": "b"},
                "spec": {"containers": value, "volumes": value, "selector": value, "ports": value,
                         "rules": value, "tls": value, "template": value, "replicas": value},
                "status": {"phase": "Failed", "conditions": value, "containerStatuses": value,
                           "initContainerStatuses": value, "reason": value, "message": value},
            }));
        }
    }
    // The result has no meaning. The test fails if a function panics.
    let snapshot = Snapshot::new(&objects).with_complete_kinds(DIAGNOSED_KINDS);
    diagnose(&snapshot, NOW.parse().unwrap());
    crate::relations(&snapshot);
    for object in &objects {
        crate::summarize(object, NOW.parse().unwrap());
        crate::compare(object, &objects[0]);
    }
}

#[test]
fn a_user_without_permissions_gets_no_wrong_finding() {
    // The snapshot has no Secrets, no pods, and no classes.
    let objects = [
        object(
            "v1",
            "Service",
            "api",
            json!({"spec": {"selector": {"app": "api"}}}),
        ),
        object(
            "networking.k8s.io/v1",
            "Ingress",
            "shop",
            json!({"spec": {
                "ingressClassName": "nginx",
                "tls": [{"secretName": "tls"}],
                "defaultBackend": {"service": {"name": "lost", "port": {"number": 80}}},
            }}),
        ),
        object(
            "v1",
            "PersistentVolumeClaim",
            "data",
            json!({"spec": {"storageClassName": "fast"}, "status": {"phase": "Pending"}}),
        ),
    ];
    let snapshot = Snapshot::new(&objects);
    assert_healthy(&diagnose(&snapshot, NOW.parse().unwrap()));
}

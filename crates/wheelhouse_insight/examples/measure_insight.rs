//! Measures the time for the diagnosis of a large cluster.
//!
//! Run it with `cargo run --release --package wheelhouse_insight --example measure_insight`.

use std::time::{Duration, Instant};

use jiff::Timestamp;
use serde_json::{Value, json};
use wheelhouse_insight::{DIAGNOSED_KINDS, Snapshot, diagnose, relations, summarize};

const OBJECTS: usize = 10_000;

/// The objects of one application: a Deployment, a ReplicaSet, three pods, a Service, a
/// ConfigMap, a Secret, an Ingress, and an event.
const OBJECTS_OF_AN_APPLICATION: usize = 10;

const NAMESPACES: usize = 20;

/// The number of measurements. The slowest one counts.
const RUNS: usize = 20;

fn application(number: usize, is_broken: bool) -> Vec<Value> {
    let namespace = format!("team-{}", number % NAMESPACES);
    let app = format!("app-{number}");
    let object = |version: &str, kind: &str, name: &str, rest: Value| {
        let mut object = json!({
            "apiVersion": version,
            "kind": kind,
            "metadata": {
                "namespace": namespace, "name": name, "labels": {"app": app},
                "creationTimestamp": "2026-12-30T00:00:00Z",
            },
        });
        for (key, value) in rest.as_object().into_iter().flatten() {
            object[key] = value.clone();
        }
        object
    };
    let owned = |mut object: Value, kind: &str, name: &str| {
        let owner = json!({
            "apiVersion": "apps/v1", "kind": kind, "name": name, "controller": true,
        });
        object["metadata"]["ownerReferences"] = json!([owner]);
        object
    };
    let set = format!("{app}-1");
    let template = json!({"metadata": {"labels": {"app": app}}});
    let route = json!({"path": "/", "backend": {"service": {"name": app, "port": {"number": 80}}}});
    let mut objects = vec![
        object(
            "apps/v1",
            "Deployment",
            &app,
            json!({"spec": {"replicas": 3, "template": template}, "status": {"replicas": 3}}),
        ),
        owned(
            object("apps/v1", "ReplicaSet", &set, json!({})),
            "Deployment",
            &app,
        ),
        object(
            "v1",
            "Service",
            &app,
            json!({"spec": {"selector": {"app": app}, "ports": [{"port": 80, "targetPort": 80}]}}),
        ),
        object("v1", "ConfigMap", &app, json!({"data": {"url": "a"}})),
        object(
            "v1",
            "Secret",
            &app,
            json!({"type": "Opaque", "data": {"token": "YQ=="}}),
        ),
        object(
            "networking.k8s.io/v1",
            "Ingress",
            &app,
            json!({"spec": {"rules": [{"host": app, "http": {"paths": [route]}}]}}),
        ),
        json!({
            "apiVersion": "v1",
            "kind": "Event",
            "metadata": {"namespace": namespace, "name": format!("{app}.event")},
            "involvedObject": {"kind": "Pod", "namespace": namespace, "name": format!("{set}-0")},
            "reason": "Pulled",
            "message": "Container image already present on machine",
            "lastTimestamp": "2026-12-30T11:59:00Z",
        }),
    ];
    let state = if is_broken {
        let message = format!("secret \"{app}x\" not found");
        json!({"waiting": {"reason": "CreateContainerConfigError", "message": message}})
    } else {
        json!({"running": {"startedAt": "2026-12-30T00:00:00Z"}})
    };
    let ready = if is_broken { "False" } else { "True" };
    for index in 0..3 {
        let pod = object(
            "v1",
            "Pod",
            &format!("{set}-{index}"),
            json!({
                "spec": {
                    "nodeName": "node-1",
                    "containers": [{
                        "name": "app", "image": "shop/api:1",
                        "ports": [{"containerPort": 80}],
                        "envFrom": [{"configMapRef": {"name": app}}, {"secretRef": {"name": app}}],
                    }],
                },
                "status": {
                    "phase": "Running",
                    "conditions": [
                        {"type": "PodScheduled", "status": "True"},
                        {"type": "Ready", "status": ready},
                    ],
                    "containerStatuses": [{
                        "name": "app", "ready": !is_broken, "restartCount": 0, "state": state,
                    }],
                },
            }),
        );
        objects.push(owned(pod, "ReplicaSet", &set));
    }
    objects
}

/// Returns the time of the slowest run.
fn slowest<T>(mut work: impl FnMut() -> T) -> Duration {
    (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            std::hint::black_box(work());
            start.elapsed()
        })
        .max()
        .unwrap_or_default()
}

fn main() {
    let now: Timestamp = "2026-12-30T12:00:00Z".parse().expect("the time is valid");
    for (title, broken_part) in [("1 of 50 broken", 50), ("all broken", 1)] {
        let objects: Vec<Value> = (0..OBJECTS / OBJECTS_OF_AN_APPLICATION)
            .flat_map(|number| application(number, number % broken_part == 0))
            .collect();
        let snapshot = || Snapshot::new(&objects).with_complete_kinds(DIAGNOSED_KINDS);
        let index = snapshot();
        println!(
            "{} objects, {title}: {} findings",
            objects.len(),
            diagnose(&index, now).len()
        );
        println!("  Snapshot::new  {:?}", slowest(snapshot));
        println!("  diagnose       {:?}", slowest(|| diagnose(&index, now)));
        println!("  relations      {:?}", slowest(|| relations(&index)));
        let summaries = || {
            let summaries = objects.iter().map(|object| summarize(object, now));
            summaries.collect::<Vec<_>>()
        };
        println!("  summarize all  {:?}", slowest(summaries));
    }
}

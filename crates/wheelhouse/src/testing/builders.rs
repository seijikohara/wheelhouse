//! Builds the JSON of invented objects.

use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};

/// The labels, the image, and the resources of the pods of an invented workload.
#[derive(Clone, Debug)]
pub struct Template {
    pub app: &'static str,
    pub image: &'static str,
    pub port: u16,
    /// The requested processor time in thousandths, and the memory in MiB.
    pub requests: (u32, u32),
    pub limits: (u32, u32),
    pub config: Option<&'static str>,
    pub secret: Option<&'static str>,
}

/// Returns the text of the time some minutes ago.
pub fn minutes_ago(minutes: i64) -> String {
    let time = Timestamp::now() - SignedDuration::from_mins(minutes);
    time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub const HOUR: i64 = 60;
pub const DAY: i64 = 24 * HOUR;

/// Adds the fields of a map to another one, at all levels.
pub fn merge(target: &mut Value, source: Value) {
    match (target, source) {
        (Value::Object(target), Value::Object(source)) => {
            for (key, value) in source {
                merge(target.entry(key).or_insert(Value::Null), value);
            }
        }
        (target, source) => *target = source,
    }
}

pub fn with(mut object: Value, changes: Value) -> Value {
    merge(&mut object, changes);
    object
}

/// Creates an object. An empty namespace means an object of the whole cluster.
pub fn object(
    version: &str,
    kind: &str,
    namespace: &str,
    name: &str,
    age: i64,
    rest: Value,
) -> Value {
    let mut object = json!({
        "apiVersion": version,
        "kind": kind,
        "metadata": {
            "name": name,
            "uid": format!("{kind}/{namespace}/{name}"),
            "resourceVersion": "1",
            "creationTimestamp": minutes_ago(age),
        },
    });
    if !namespace.is_empty() {
        object["metadata"]["namespace"] = namespace.into();
    }
    merge(&mut object, rest);
    object
}

pub fn owned(object: Value, version: &str, kind: &str, name: &str) -> Value {
    let namespace = object["metadata"]["namespace"].as_str().unwrap_or_default();
    let owner = json!({
        "apiVersion": version,
        "kind": kind,
        "name": name,
        "uid": format!("{kind}/{namespace}/{name}"),
        "controller": true,
    });
    with(object, json!({"metadata": {"ownerReferences": [owner]}}))
}

impl Template {
    fn spec(&self) -> Value {
        let mut env = vec![json!({"name": "LOG_LEVEL", "value": "info"})];
        env.extend(self.config.map(|name| {
            json!({
                "name": "REGION",
                "valueFrom": {"configMapKeyRef": {"name": name, "key": "region"}},
            })
        }));
        env.extend(self.secret.map(|name| {
            json!({
                "name": "API_TOKEN",
                "valueFrom": {"secretKeyRef": {"name": name, "key": "token"}},
            })
        }));
        let amounts = |(cpu, memory): (u32, u32)| json!({"cpu": format!("{cpu}m"), "memory": format!("{memory}Mi")});
        let mut container = json!({
            "name": self.app,
            "image": self.image,
            "ports": [{"name": "http", "containerPort": self.port, "protocol": "TCP"}],
            "env": env,
            "resources": {"requests": amounts(self.requests), "limits": amounts(self.limits)},
        });
        let mut spec = json!({"restartPolicy": "Always", "serviceAccountName": "default"});
        if let Some(name) = self.config {
            container["volumeMounts"] = json!([{"name": "settings", "mountPath": "/etc/settings"}]);
            spec["volumes"] = json!([{"name": "settings", "configMap": {"name": name}}]);
        }
        spec["containers"] = json!([container]);
        spec
    }

    fn labels(&self) -> Value {
        json!({"app": self.app})
    }

    /// Creates a deployment and its replica set.
    pub fn deployment(&self, namespace: &str, ready: u32, wanted: u32, age: i64) -> Vec<Value> {
        let hash = self.hash();
        let template = json!({"metadata": {"labels": self.labels()}, "spec": self.spec()});
        let selector = json!({"matchLabels": self.labels()});
        let is_ready = ready >= wanted;
        let status = json!({
            "observedGeneration": 1,
            "replicas": wanted,
            "updatedReplicas": wanted,
            "readyReplicas": ready,
            "availableReplicas": ready,
            "conditions": [{
                "type": "Available",
                "status": if is_ready { "True" } else { "False" },
                "reason": if is_ready { "MinimumReplicasAvailable" } else { "MinimumReplicasUnavailable" },
                "lastTransitionTime": minutes_ago(age.min(26)),
            }, {
                "type": "Progressing",
                "status": "True",
                "reason": "NewReplicaSetAvailable",
                "lastTransitionTime": minutes_ago(age),
            }],
        });
        let deployment = object(
            "apps/v1",
            "Deployment",
            namespace,
            self.app,
            age,
            json!({
                "metadata": {
                    "generation": 1,
                    "labels": self.labels(),
                    "annotations": {"deployment.kubernetes.io/revision": "3"},
                },
                "spec": {
                    "replicas": wanted,
                    "selector": selector.clone(),
                    "strategy": {"type": "RollingUpdate"},
                    "template": template.clone(),
                },
                "status": status,
            }),
        );
        let set = object(
            "apps/v1",
            "ReplicaSet",
            namespace,
            &format!("{}-{hash}", self.app),
            age,
            json!({
                "metadata": {"labels": self.labels()},
                "spec": {"replicas": wanted, "selector": selector, "template": template},
                "status": {"replicas": wanted, "readyReplicas": ready, "availableReplicas": ready},
            }),
        );
        vec![deployment, owned(set, "apps/v1", "Deployment", self.app)]
    }

    /// Returns the part of a pod name that belongs to the replica set.
    fn hash(&self) -> String {
        let sum = self.app.bytes().fold(7_u32, |sum, byte| {
            sum.wrapping_mul(31).wrapping_add(u32::from(byte))
        });
        format!("{sum:08x}")
    }

    /// Creates a healthy pod of the deployment.
    pub fn pod(&self, namespace: &str, number: usize, node: &str, age: i64) -> Value {
        const LETTERS: &[u8] = b"bcdfghjklmnpqrstvwxz";
        let suffix: String = (0..5)
            .map(|position| {
                let index = (number * 7 + position * 11 + self.app.len() * 3 + number * position)
                    % LETTERS.len();
                char::from(LETTERS[index])
            })
            .collect();
        let set = format!("{}-{}", self.app, self.hash());
        let pod = self.pod_named(namespace, &format!("{set}-{suffix}"), node, age);
        owned(pod, "apps/v1", "ReplicaSet", &set)
    }

    /// Creates a healthy pod without an owner.
    pub fn pod_named(&self, namespace: &str, name: &str, node: &str, age: i64) -> Value {
        let started = minutes_ago(age);
        let condition =
            |kind: &str| json!({"type": kind, "status": "True", "lastTransitionTime": started});
        let mut spec = self.spec();
        spec["nodeName"] = node.into();
        object(
            "v1",
            "Pod",
            namespace,
            name,
            age,
            json!({
                "metadata": {"labels": self.labels()},
                "spec": spec,
                "status": {
                    "phase": "Running",
                    "podIP": format!("10.42.{}.{}", node.len(), name.len() * 5 % 250),
                    "hostIP": "192.168.4.21",
                    "startTime": started,
                    "conditions": [
                        condition("PodScheduled"),
                        condition("Initialized"),
                        condition("ContainersReady"),
                        condition("Ready"),
                    ],
                    "containerStatuses": [{
                        "name": self.app,
                        "image": self.image,
                        "ready": true,
                        "started": true,
                        "restartCount": 0,
                        "state": {"running": {"startedAt": started}},
                    }],
                },
            }),
        )
    }

    /// Creates a service for the pods.
    pub fn service(&self, namespace: &str, age: i64) -> Value {
        object(
            "v1",
            "Service",
            namespace,
            self.app,
            age,
            json!({
                "spec": {
                    "type": "ClusterIP",
                    "clusterIP": format!("10.96.{}.{}", self.app.len(), self.port % 250),
                    "selector": self.labels(),
                    "ports": [{"name": "http", "port": 80, "targetPort": self.port, "protocol": "TCP"}],
                },
            }),
        )
    }
}

/// Changes a pod so that its container is not ready. The changes apply to the status
/// of the container.
pub fn broken(mut pod: Value, phase: &str, status: Value) -> Value {
    for index in [2, 3] {
        pod["status"]["conditions"][index]["status"] = "False".into();
    }
    pod["status"]["phase"] = phase.into();
    let container = &mut pod["status"]["containerStatuses"][0];
    container["ready"] = false.into();
    container["state"] = Value::Null;
    merge(container, status);
    pod
}

pub fn event(
    object: &Value,
    is_warning: bool,
    reason: &str,
    message: &str,
    count: u32,
    age: i64,
) -> Value {
    let text = |field: &str| object["metadata"][field].as_str().unwrap_or_default();
    let (namespace, name) = (text("namespace"), text("name"));
    let kind = object["kind"].as_str().unwrap_or_default();
    let place = if namespace.is_empty() {
        "default"
    } else {
        namespace
    };
    self::object(
        "v1",
        "Event",
        place,
        &format!("{name}.{}", reason.to_lowercase()),
        age + i64::from(count),
        json!({
            "involvedObject": {
                "apiVersion": object["apiVersion"],
                "kind": kind,
                "namespace": namespace,
                "name": name,
                "uid": text("uid"),
            },
            "type": if is_warning { "Warning" } else { "Normal" },
            "reason": reason,
            "message": message,
            "count": count,
            "source": {"component": "kubelet"},
            "firstTimestamp": minutes_ago(age + i64::from(count)),
            "lastTimestamp": minutes_ago(age),
        }),
    )
}

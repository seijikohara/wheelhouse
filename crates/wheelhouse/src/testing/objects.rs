//! The objects of the invented clusters.

use serde_json::{Value, json};

use super::builders::{
    DAY, HOUR, Template, broken, event, merge, minutes_ago, object, owned, with,
};

const SHOP: &str = "shop";
const PAYMENTS: &str = "payments";
const NODES: [&str; 3] = ["node-a", "node-b", "node-c"];

const fn template(app: &'static str, image: &'static str, port: u16) -> Template {
    Template {
        app,
        image,
        port,
        requests: (100, 128),
        limits: (500, 256),
        config: None,
        secret: None,
    }
}

/// Adds a healthy deployment with its pods and its service.
fn healthy(objects: &mut Vec<Value>, namespace: &str, template: &Template, pods: u32, age: i64) {
    objects.extend(template.deployment(namespace, pods, pods, age));
    objects.push(template.service(namespace, age));
    for number in 0..pods as usize {
        let node = NODES[number % NODES.len()];
        objects.push(template.pod(namespace, number, node, age - number as i64 * 7));
    }
}

/// Returns the objects of the cluster `staging`, which has some problems.
pub fn staging() -> Vec<Value> {
    let mut objects = nodes();
    objects.extend(shop());
    objects.extend(payments());
    objects.extend(jobs());
    objects.extend(storage());
    objects.extend(extensions());
    objects
}

/// Returns the objects of the cluster `production`. The same programs have other
/// settings, and no program has a problem.
pub fn production() -> Vec<Value> {
    let mut objects = nodes();
    let web = Template {
        requests: (250, 256),
        limits: (1_000, 512),
        config: Some("web-settings"),
        ..template("web", "registry.example.com/shop/web:4.11.2", 8080)
    };
    healthy(&mut objects, SHOP, &web, 6, 12 * DAY);
    let api = Template {
        requests: (200, 256),
        limits: (1_000, 512),
        config: Some("api-settings"),
        secret: Some("api-credentials"),
        ..template("api", "registry.example.com/shop/api:2.7.4", 8080)
    };
    healthy(&mut objects, SHOP, &api, 4, 12 * DAY);
    let checkout = template("checkout", "registry.example.com/shop/checkout:1.9.0", 8080);
    healthy(&mut objects, SHOP, &checkout, 3, 9 * DAY);
    let catalog = template("catalog", "registry.example.com/shop/catalog:3.2.0", 8080);
    healthy(&mut objects, SHOP, &catalog, 5, 30 * DAY);
    objects.push(config_map("api-settings", "eu-west", "4000", 40 * DAY));
    objects.push(config_map("web-settings", "eu-west", "1500", 40 * DAY));
    objects.push(credentials("cHJvZHVjdGlvbg=="));
    objects
}

fn config_map(name: &str, region: &str, timeout: &str, age: i64) -> Value {
    object(
        "v1",
        "ConfigMap",
        SHOP,
        name,
        age,
        json!({"data": {
            "region": region,
            "timeout-ms": timeout,
            "features.yaml": "search: true\nwishlist: false\n",
        }}),
    )
}

fn credentials(token: &str) -> Value {
    object(
        "v1",
        "Secret",
        SHOP,
        "api-credentials",
        40 * DAY,
        json!({"type": "Opaque", "data": {"token": token, "user": "YXBp"}}),
    )
}

fn nodes() -> Vec<Value> {
    let mut objects: Vec<Value> = ["default", SHOP, PAYMENTS, "monitoring"]
        .into_iter()
        .map(|name| {
            object(
                "v1",
                "Namespace",
                "",
                name,
                180 * DAY,
                json!({"status": {"phase": "Active"}}),
            )
        })
        .collect();
    objects.extend(NODES.into_iter().enumerate().map(|(index, name)| {
        let condition = |kind: &str, status: &str| {
            json!({
                "type": kind,
                "status": status,
                "lastTransitionTime": minutes_ago(90 * DAY),
                "lastHeartbeatTime": minutes_ago(0),
            })
        };
        object(
            "v1",
            "Node",
            "",
            name,
            90 * DAY,
            json!({
                "metadata": {"labels": {
                    "kubernetes.io/hostname": name,
                    "topology.kubernetes.io/zone": format!("zone-{}", index + 1),
                }},
                "status": {
                    "capacity": {"cpu": "4", "memory": "16Gi", "pods": "110"},
                    "allocatable": {"cpu": "3920m", "memory": "15Gi", "pods": "110"},
                    "conditions": [
                        condition("MemoryPressure", "False"),
                        condition("DiskPressure", "False"),
                        condition("PIDPressure", "False"),
                        condition("Ready", "True"),
                    ],
                    "nodeInfo": {
                        "kubeletVersion": "v1.37.4",
                        "containerRuntimeVersion": "containerd://2.2.1",
                        "osImage": "Debian GNU/Linux 13",
                        "architecture": "arm64",
                    },
                    "addresses": [{"type": "InternalIP", "address": format!("192.168.4.{}", 21 + index)}],
                },
            }),
        )
    }));
    objects
}

/// The namespace with the problems.
fn shop() -> Vec<Value> {
    let mut objects = Vec::new();
    let web = Template {
        config: Some("web-settings"),
        ..template("web", "registry.example.com/shop/web:4.12.0", 8080)
    };
    healthy(&mut objects, SHOP, &web, 6, 3 * DAY);
    healthy(
        &mut objects,
        SHOP,
        &template("catalog", "registry.example.com/shop/catalog:3.2.0", 8080),
        5,
        30 * DAY,
    );
    healthy(
        &mut objects,
        SHOP,
        &template("cart", "registry.example.com/shop/cart:2.0.3", 8080),
        3,
        21 * DAY,
    );
    objects.extend(crashing_api());
    objects.extend(missing_image());
    objects.extend(broken_search());
    objects.push(config_map("api-settings", "eu-north", "1500", 40 * DAY));
    objects.push(config_map("web-settings", "eu-north", "1500", 40 * DAY));
    objects.push(credentials("c3RhZ2luZw=="));
    objects
}

/// A program that ends because of a missing setting.
fn crashing_api() -> Vec<Value> {
    let api = Template {
        config: Some("api-settings"),
        secret: Some("api-credentials"),
        ..template("api", "registry.example.com/shop/api:2.8.0", 8080)
    };
    let mut objects = api.deployment(SHOP, 0, 2, 12 * DAY);
    objects.push(api.service(SHOP, 40 * DAY));
    for number in 0..2 {
        let pod = broken(
            api.pod(SHOP, number, NODES[number + 1], 26),
            "Running",
            json!({
                "restartCount": 9 - number,
                "started": false,
                "state": {"waiting": {
                    "reason": "CrashLoopBackOff",
                    "message": "back-off 5m0s restarting failed container",
                }},
                "lastState": {"terminated": {
                    "exitCode": 1,
                    "reason": "Error",
                    "startedAt": minutes_ago(4),
                    "finishedAt": minutes_ago(3),
                }},
            }),
        );
        objects.push(event(
            &pod,
            true,
            "BackOff",
            "Back-off restarting failed container api in pod",
            41,
            1,
        ));
        objects.push(event(
            &pod,
            false,
            "Pulled",
            "Container image \"registry.example.com/shop/api:2.8.0\" already present on machine",
            9,
            3,
        ));
        objects.push(pod);
    }
    objects.push(ingress("api", "api.example.com", "api"));
    objects
}

/// An image with a tag that does not exist.
fn missing_image() -> Vec<Value> {
    const IMAGE: &str = "registry.example.com/shop/checkout:1.10.0-rc2";
    let checkout = template("checkout", IMAGE, 8080);
    let mut objects = checkout.deployment(SHOP, 0, 1, 9 * DAY);
    objects.push(checkout.service(SHOP, 9 * DAY));
    let pod = broken(
        checkout.pod(SHOP, 0, NODES[0], 48),
        "Pending",
        json!({
            "started": false,
            "state": {"waiting": {
                "reason": "ImagePullBackOff",
                "message": format!("Back-off pulling image \"{IMAGE}\": ErrImagePull: {IMAGE}: not found"),
            }},
        }),
    );
    objects.push(event(
        &pod,
        true,
        "Failed",
        &format!("Failed to pull image \"{IMAGE}\": rpc error: code = NotFound desc = failed to pull and unpack image \"{IMAGE}\": failed to resolve reference \"{IMAGE}\": {IMAGE}: not found"),
        12,
        2,
    ));
    objects.push(pod);
    objects
}

/// A service with a selector that no pod matches.
fn broken_search() -> Vec<Value> {
    let search = template("search", "registry.example.com/shop/search:5.1.0", 9200);
    let mut objects = search.deployment(SHOP, 2, 2, 6 * DAY);
    for (number, node) in NODES.into_iter().take(2).enumerate() {
        objects.push(search.pod(SHOP, number, node, 6 * DAY));
    }
    objects.push(with(
        search.service(SHOP, 40 * DAY),
        json!({"spec": {"selector": {"app": "search-v2"}}}),
    ));
    objects.push(ingress("search", "search.example.com", "search"));
    objects.push(ingress("web", "shop.example.com", "web"));
    objects
}

fn ingress(name: &str, host: &str, service: &str) -> Value {
    object(
        "networking.k8s.io/v1",
        "Ingress",
        SHOP,
        name,
        40 * DAY,
        json!({
            "spec": {
                "ingressClassName": "edge",
                "rules": [{"host": host, "http": {"paths": [{
                    "path": "/",
                    "pathType": "Prefix",
                    "backend": {"service": {"name": service, "port": {"number": 80}}},
                }]}}],
            },
            "status": {"loadBalancer": {"ingress": [{"ip": "192.168.4.40"}]}},
        }),
    )
}

fn payments() -> Vec<Value> {
    let mut objects = Vec::new();
    let ledger = template("ledger", "registry.example.com/payments/ledger:7.3.1", 8443);
    healthy(&mut objects, PAYMENTS, &ledger, 3, 14 * DAY);
    let gateway = template(
        "gateway",
        "registry.example.com/payments/gateway:2.2.0",
        8080,
    );
    healthy(&mut objects, PAYMENTS, &gateway, 2, 14 * DAY);
    objects
}

fn jobs() -> Vec<Value> {
    let report = template(
        "nightly-report",
        "registry.example.com/shop/report:1.4.0",
        8080,
    );
    let spec = json!({"template": {"spec": {
        "restartPolicy": "Never",
        "containers": [{"name": "report", "image": report.image}],
    }}});
    let mut objects = vec![object(
        "batch/v1",
        "CronJob",
        SHOP,
        report.app,
        60 * DAY,
        json!({
            "spec": {
                "schedule": "30 2 * * *",
                "timeZone": "Etc/UTC",
                "suspend": false,
                "concurrencyPolicy": "Forbid",
                "jobTemplate": {"spec": spec},
            },
            "status": {
                "lastScheduleTime": minutes_ago(7 * HOUR),
                "lastSuccessfulTime": minutes_ago(7 * HOUR - 4),
            },
        }),
    )];
    for (name, age) in [
        ("nightly-report-29411", 7 * HOUR),
        ("nightly-report-29410", 31 * HOUR),
    ] {
        let job = object(
            "batch/v1",
            "Job",
            SHOP,
            name,
            age,
            json!({
                "spec": merged(&spec, json!({"completions": 1, "parallelism": 1})),
                "status": {
                    "succeeded": 1,
                    "startTime": minutes_ago(age),
                    "completionTime": minutes_ago(age - 4),
                    "conditions": [{
                        "type": "Complete",
                        "status": "True",
                        "lastTransitionTime": minutes_ago(age - 4),
                    }],
                },
            }),
        );
        objects.push(owned(job, "batch/v1", "CronJob", report.app));
        let mut pod = report.pod_named(SHOP, &format!("{name}-x7k2p"), NODES[2], age);
        merge(
            &mut pod,
            json!({
                "spec": {"restartPolicy": "Never"},
                "status": {"phase": "Succeeded"},
            }),
        );
        let container = &mut pod["status"]["containerStatuses"][0];
        container["ready"] = false.into();
        container["state"] = json!({"terminated": {
            "exitCode": 0,
            "reason": "Completed",
            "startedAt": minutes_ago(age),
            "finishedAt": minutes_ago(age - 4),
        }});
        objects.push(owned(pod, "batch/v1", "Job", name));
    }
    objects
}

fn merged(value: &Value, changes: Value) -> Value {
    with(value.clone(), changes)
}

/// A database with a volume.
fn storage() -> Vec<Value> {
    let database = Template {
        requests: (250, 512),
        limits: (1_000, 1_024),
        ..template("orders-db", "docker.io/library/postgres:18.1", 5432)
    };
    let labels = json!({"app": database.app});
    let mut pod = database.pod_named(SHOP, "orders-db-0", NODES[1], 21 * DAY);
    pod["spec"]["volumes"] = json!([{
        "name": "data",
        "persistentVolumeClaim": {"claimName": "data-orders-db-0"},
    }]);
    let set = object(
        "apps/v1",
        "StatefulSet",
        SHOP,
        database.app,
        90 * DAY,
        json!({
            "spec": {
                "replicas": 1,
                "serviceName": database.app,
                "selector": {"matchLabels": labels.clone()},
                "template": {"metadata": {"labels": labels}, "spec": pod["spec"]},
            },
            "status": {"replicas": 1, "readyReplicas": 1, "currentReplicas": 1, "updatedReplicas": 1},
        }),
    );
    let claim = object(
        "v1",
        "PersistentVolumeClaim",
        SHOP,
        "data-orders-db-0",
        90 * DAY,
        json!({
            "spec": {
                "accessModes": ["ReadWriteOnce"],
                "storageClassName": "fast",
                "volumeName": "pv-7f21",
                "resources": {"requests": {"storage": "40Gi"}},
            },
            "status": {"phase": "Bound", "capacity": {"storage": "40Gi"}},
        }),
    );
    let class = object(
        "storage.k8s.io/v1",
        "StorageClass",
        "",
        "fast",
        180 * DAY,
        json!({"provisioner": "disk.example.com", "reclaimPolicy": "Delete"}),
    );
    vec![
        owned(pod, "apps/v1", "StatefulSet", database.app),
        database.service(SHOP, 90 * DAY),
        set,
        claim,
        class,
    ]
}

/// Service accounts, objects of types that are not part of Kubernetes, and an
/// autoscaler.
fn extensions() -> Vec<Value> {
    let certificate = |name: &str, host: &str| {
        object(
            "cert-manager.io/v1",
            "Certificate",
            SHOP,
            name,
            60 * DAY,
            json!({
                "spec": {"secretName": format!("{name}-tls"), "dnsNames": [host]},
                "status": {"conditions": [{"type": "Ready", "status": "True"}]},
            }),
        )
    };
    let autoscaler = object(
        "autoscaling/v2",
        "HorizontalPodAutoscaler",
        SHOP,
        "web",
        40 * DAY,
        json!({
            "spec": {
                "minReplicas": 3,
                "maxReplicas": 12,
                "scaleTargetRef": {"apiVersion": "apps/v1", "kind": "Deployment", "name": "web"},
            },
            "status": {"currentReplicas": 6, "desiredReplicas": 6, "conditions": [
                {"type": "AbleToScale", "status": "True"},
                {"type": "ScalingActive", "status": "True"},
            ]},
        }),
    );
    let account = |namespace: &str| {
        let age = 200 * DAY;
        object("v1", "ServiceAccount", namespace, "default", age, json!({}))
    };
    vec![
        account(SHOP),
        account(PAYMENTS),
        certificate("web", "shop.example.com"),
        certificate("search", "search.example.com"),
        autoscaler,
    ]
}

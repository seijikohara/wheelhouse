//! One line about the state of an object.

use jiff::Timestamp;
use serde_json::Value;

use crate::{
    age::{count, count_of, long_duration},
    ingress::backends,
    object::{condition, condition_with, group, items, long_running_containers, text, time},
};

/// The state of an object in a few words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// The words, such as `3 of 4 ready`. The text is empty if the object has no
    /// state.
    pub text: String,
    /// The meaning of the words.
    pub health: Health,
}

/// The meaning of a state. The app shows it as a color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Health {
    /// The object works, or its work is complete.
    Good,
    /// The object changes, starts, or waits.
    Pending,
    /// The object does not work.
    Bad,
    /// A person turned the object off.
    Off,
    /// The object has no state, or an unknown one.
    Unknown,
}

impl Summary {
    fn new(health: Health, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            health,
        }
    }
}

/// Describes the state of an object in a few words.
///
/// An unknown kind gets a summary if it has a condition or a phase in the common
/// form.
pub fn summarize(object: &Value, now: Timestamp) -> Summary {
    let (group, kind) = (group(object), text(&object["kind"]));
    // The status of a pod knows more about its end.
    let is_deleted = !object["metadata"]["deletionTimestamp"].is_null();
    if is_deleted && (group, kind) != ("", "Pod") {
        return Summary::new(Health::Pending, "Terminating");
    }
    match (group, kind) {
        ("", "Pod") => pod(object, now),
        ("", "ConfigMap" | "Secret") => {
            let keys = ["data", "binaryData"]
                .iter()
                .filter_map(|field| object[*field].as_object())
                .map(serde_json::Map::len)
                .sum::<usize>();
            Summary::new(Health::Unknown, count_of(keys, "key"))
        }
        ("", "Service") => service(object),
        ("", "Node") => node(object),
        ("", "PersistentVolumeClaim" | "PersistentVolume") => volume(object),
        ("", "ReplicationController") | ("apps", "Deployment" | "ReplicaSet" | "StatefulSet") => {
            let desired = object["spec"]["replicas"].as_i64().unwrap_or(1);
            workload(object, desired, "readyReplicas")
        }
        ("apps", "DaemonSet") => {
            let desired = status_number(object, "desiredNumberScheduled");
            workload(object, desired, "numberReady")
        }
        ("batch", "Job") => job(object, now),
        ("batch", "CronJob") => cron_job(object, now),
        ("autoscaling", "HorizontalPodAutoscaler") => autoscaler(object),
        ("networking.k8s.io", "Ingress") => ingress(object),
        ("storage.k8s.io", "StorageClass") => {
            Summary::new(Health::Unknown, text(&object["provisioner"]))
        }
        _ => other(object),
    }
}

/// Returns a number in the status. The API server leaves out zero.
pub(crate) fn status_number(object: &Value, field: &str) -> i64 {
    object["status"][field].as_i64().unwrap_or(0)
}

/// Returns the time since a point in words, such as ` for 3 days`.
fn duration_since(start: &Value, now: Timestamp) -> String {
    time(start).map_or_else(String::new, |start| {
        format!(" for {}", long_duration(now.duration_since(start)))
    })
}

fn pod(pod: &Value, now: Timestamp) -> Summary {
    let status = &pod["status"];
    let phase = text(&status["phase"]);
    let is_over = matches!(phase, "Succeeded" | "Failed");
    if !pod["metadata"]["deletionTimestamp"].is_null() && !is_over {
        return Summary::new(Health::Pending, "Terminating");
    }
    match phase {
        "Succeeded" => return Summary::new(Health::Good, "Completed"),
        "Failed" => {
            let reason = text(&status["reason"]);
            let reason = if reason.is_empty() { "Failed" } else { reason };
            return Summary::new(Health::Bad, reason);
        }
        _ => {}
    }
    if let Some((reason, is_init)) = waiting_reason(pod) {
        // The first two reasons belong to a normal start.
        return if matches!(reason, "ContainerCreating" | "PodInitializing") {
            Summary::new(Health::Pending, "Starting")
        } else if is_init {
            Summary::new(Health::Bad, format!("{reason} in an init container"))
        } else {
            Summary::new(Health::Bad, reason)
        };
    }
    let scheduled = condition_with(pod, "PodScheduled", "False");
    if let Some(scheduled) = scheduled {
        return if scheduled["reason"] == "SchedulingGated" {
            Summary::new(Health::Pending, "Held back by a scheduling gate")
        } else {
            Summary::new(Health::Pending, "Waiting for a node")
        };
    }
    if phase != "Running" {
        let text = if phase.is_empty() { "Unknown" } else { phase };
        return Summary::new(Health::Pending, text);
    }
    let total = long_running_containers(&pod["spec"]).count();
    // An init container that runs and is ready is a sidecar.
    let ready = ["containerStatuses", "initContainerStatuses"]
        .iter()
        .flat_map(|field| items(&status[*field]))
        .filter(|container| container["ready"] == true && !container["state"]["running"].is_null())
        .count();
    if ready >= total && condition_with(pod, "Ready", "False").is_none() {
        let duration = duration_since(&status["startTime"], now);
        Summary::new(Health::Good, format!("Running{duration}"))
    } else {
        Summary::new(Health::Pending, format!("{ready} of {total} ready"))
    }
}

/// Returns the reason why a container of a pod does not run, and whether the
/// container belongs to the initialization.
///
/// An error comes before a reason that belongs to a normal start.
fn waiting_reason(pod: &Value) -> Option<(&str, bool)> {
    [
        ("initContainerStatuses", true),
        ("containerStatuses", false),
    ]
    .into_iter()
    .flat_map(|(field, is_init)| {
        items(&pod["status"][field])
            .iter()
            .map(move |container| (container, is_init))
    })
    .filter_map(|(container, is_init)| {
        Some((container["state"]["waiting"]["reason"].as_str()?, is_init))
    })
    .min_by_key(|(reason, _)| matches!(*reason, "ContainerCreating" | "PodInitializing"))
}

fn workload(object: &Value, desired: i64, ready_field: &str) -> Summary {
    if desired == 0 {
        let is_daemon_set = object["kind"] == "DaemonSet";
        let text = if is_daemon_set {
            "No matching nodes"
        } else {
            "Scaled to zero"
        };
        return Summary::new(Health::Off, text);
    }
    let ready = status_number(object, ready_field);
    let has_failed = condition_with(object, "Progressing", "False")
        .is_some_and(|condition| condition["reason"] == "ProgressDeadlineExceeded");
    let health = if has_failed {
        Health::Bad
    } else if ready >= desired {
        Health::Good
    } else {
        Health::Pending
    };
    let paused = if object["spec"]["paused"] == true {
        ", paused"
    } else {
        ""
    };
    Summary::new(health, format!("{ready} of {desired} ready{paused}"))
}

fn job(job: &Value, now: Timestamp) -> Summary {
    let is_true = |kind| condition_with(job, kind, "True").is_some();
    if is_true("Complete") {
        Summary::new(Health::Good, "Completed")
    } else if is_true("Failed") {
        Summary::new(Health::Bad, "Failed")
    } else if job["spec"]["suspend"] == true {
        Summary::new(Health::Off, "Suspended")
    } else if status_number(job, "active") > 0 {
        let duration = duration_since(&job["status"]["startTime"], now);
        Summary::new(Health::Pending, format!("Running{duration}"))
    } else {
        Summary::new(Health::Pending, "Starting")
    }
}

fn cron_job(cron_job: &Value, now: Timestamp) -> Summary {
    let status = &cron_job["status"];
    if cron_job["spec"]["suspend"] == true {
        return Summary::new(Health::Off, "Suspended");
    }
    if !items(&status["active"]).is_empty() {
        return Summary::new(Health::Good, "Running");
    }
    match time(&status["lastScheduleTime"]) {
        Some(last) => {
            let ago = long_duration(now.duration_since(last));
            Summary::new(Health::Good, format!("Last run {ago} ago"))
        }
        None => Summary::new(Health::Pending, "No run yet"),
    }
}

fn service(service: &Value) -> Summary {
    let spec = &service["spec"];
    let addresses = items(&service["status"]["loadBalancer"]["ingress"]);
    match text(&spec["type"]) {
        "LoadBalancer" if addresses.is_empty() => {
            Summary::new(Health::Pending, "Waiting for an address")
        }
        "LoadBalancer" => Summary::new(Health::Good, address(&addresses[0])),
        "ExternalName" => {
            let target = text(&spec["externalName"]);
            Summary::new(Health::Unknown, format!("Alias of {target}"))
        }
        _ if spec["clusterIP"] == "None" => Summary::new(Health::Unknown, "Headless"),
        _ => Summary::new(Health::Unknown, text(&spec["clusterIP"])),
    }
}

/// Returns the name or the number of a load balancer.
fn address(ingress: &Value) -> &str {
    ingress["hostname"]
        .as_str()
        .unwrap_or_else(|| text(&ingress["ip"]))
}

fn ingress(ingress: &Value) -> Summary {
    let mut hosts: Vec<&str> = backends(ingress)
        .map(|backend| {
            if backend.host.is_empty() {
                "all hosts"
            } else {
                backend.host
            }
        })
        .collect();
    hosts.sort_unstable();
    hosts.dedup();
    Summary::new(Health::Unknown, hosts.join(", "))
}

fn node(node: &Value) -> Summary {
    let is_ready = condition_with(node, "Ready", "True").is_some();
    let closed = if node["spec"]["unschedulable"] == true {
        ", closed for new pods"
    } else {
        ""
    };
    if is_ready {
        Summary::new(Health::Good, format!("Ready{closed}"))
    } else {
        Summary::new(Health::Bad, format!("Not ready{closed}"))
    }
}

fn volume(volume: &Value) -> Summary {
    let phase = text(&volume["status"]["phase"]);
    let health = match phase {
        "Bound" => Health::Good,
        "Lost" | "Failed" => Health::Bad,
        "Pending" | "Available" | "Released" => Health::Pending,
        _ => Health::Unknown,
    };
    // A claim has the size in the status, and a volume in the specification.
    let size = [&volume["status"], &volume["spec"]]
        .into_iter()
        .find_map(|part| part["capacity"]["storage"].as_str());
    let text = match size {
        Some(size) if phase == "Bound" => format!("Bound, {size}"),
        _ => phase.to_owned(),
    };
    Summary::new(health, text)
}

fn autoscaler(autoscaler: &Value) -> Summary {
    let minimum = autoscaler["spec"]["minReplicas"].as_i64().unwrap_or(1);
    let maximum = autoscaler["spec"]["maxReplicas"]
        .as_i64()
        .unwrap_or(minimum);
    let current = count(status_number(autoscaler, "currentReplicas"), "pod");
    let is_broken = ["AbleToScale", "ScalingActive"].iter().any(|kind| {
        condition_with(autoscaler, kind, "False")
            .is_some_and(|condition| condition["reason"] != "ScalingDisabled")
    });
    let health = if is_broken { Health::Bad } else { Health::Good };
    Summary::new(
        health,
        format!("{current}, between {minimum} and {maximum}"),
    )
}

/// Reads the common fields of custom resources.
fn other(object: &Value) -> Summary {
    if let Some(ready) = condition(object, "Ready") {
        return match text(&ready["status"]) {
            "True" => Summary::new(Health::Good, "Ready"),
            "False" => {
                let reason = text(&ready["reason"]);
                let reason = if reason.is_empty() {
                    "Not ready"
                } else {
                    reason
                };
                Summary::new(Health::Bad, reason)
            }
            _ => Summary::new(Health::Pending, "Unknown"),
        };
    }
    let phase = text(&object["status"]["phase"]);
    let health = match phase {
        "Active" | "Ready" | "Running" | "Succeeded" | "Bound" | "Healthy" => Health::Good,
        "Failed" | "Error" | "Degraded" => Health::Bad,
        "Pending" | "Progressing" => Health::Pending,
        _ => Health::Unknown,
    };
    Summary::new(health, phase)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn check(version: &str, kind: &str, mut object: Value, health: Health, text: &str) {
        object["apiVersion"] = version.into();
        object["kind"] = kind.into();
        let summary = summarize(&object, "2026-12-30T12:00:00Z".parse().unwrap());
        assert_eq!(summary, Summary::new(health, text), "{object}");
    }

    #[test]
    fn a_pod_shows_the_reason_that_matters() {
        let waiting = |reason: &str| json!([{"state": {"waiting": {"reason": reason}}}]);
        let running = json!({"ready": true, "state": {"running": {}}});
        let starting = json!({"ready": false, "state": {"running": {}}});
        let unscheduled =
            |reason: &str| json!([{"type": "PodScheduled", "status": "False", "reason": reason}]);
        for (status, health, text) in [
            (
                json!({"phase": "Running", "containerStatuses": [running, running],
                       "startTime": "2026-12-27T11:00:00Z"}),
                Health::Good,
                "Running for 3 days",
            ),
            (
                json!({"phase": "Running", "containerStatuses": [running, starting]}),
                Health::Pending,
                "1 of 2 ready",
            ),
            (
                json!({"phase": "Running", "containerStatuses": waiting("CrashLoopBackOff")}),
                Health::Bad,
                "CrashLoopBackOff",
            ),
            (
                json!({"phase": "Pending", "containerStatuses": waiting("ContainerCreating")}),
                Health::Pending,
                "Starting",
            ),
            (
                json!({"phase": "Pending", "containerStatuses": waiting("PodInitializing"),
                       "initContainerStatuses": waiting("ErrImagePull")}),
                Health::Bad,
                "ErrImagePull in an init container",
            ),
            (
                json!({"phase": "Pending", "conditions": unscheduled("Unschedulable")}),
                Health::Pending,
                "Waiting for a node",
            ),
            (
                json!({"phase": "Pending", "conditions": unscheduled("SchedulingGated")}),
                Health::Pending,
                "Held back by a scheduling gate",
            ),
            (json!({"phase": "Succeeded"}), Health::Good, "Completed"),
            (json!({"phase": "Failed"}), Health::Bad, "Failed"),
            (
                json!({"phase": "Failed", "reason": "Evicted"}),
                Health::Bad,
                "Evicted",
            ),
            (json!({"phase": "Future"}), Health::Pending, "Future"),
            (json!(null), Health::Pending, "Unknown"),
        ] {
            let spec = json!({"containers": [{"name": "a"}, {"name": "b"}]});
            check(
                "v1",
                "Pod",
                json!({"spec": spec, "status": status}),
                health,
                text,
            );
        }
        let deleted = json!({"deletionTimestamp": "2026-12-30T12:00:00Z"});
        let pod = json!({"metadata": deleted, "status": {"phase": "Running"}});
        check("v1", "Pod", pod, Health::Pending, "Terminating");
    }

    #[test]
    fn a_sidecar_counts_as_a_container() {
        let running = json!({"ready": true, "state": {"running": {}}});
        let pod = |sidecar_ready: bool| {
            json!({
                "spec": {
                    "containers": [{"name": "a"}],
                    "initContainers": [
                        {"name": "setup"},
                        {"name": "proxy", "restartPolicy": "Always"},
                    ],
                },
                "status": {
                    "phase": "Running",
                    "containerStatuses": [running],
                    "initContainerStatuses": [
                        {"ready": true, "state": {"terminated": {"exitCode": 0}}},
                        {"ready": sidecar_ready, "state": {"running": {}}},
                    ],
                },
            })
        };
        check("v1", "Pod", pod(true), Health::Good, "Running");
        check("v1", "Pod", pod(false), Health::Pending, "1 of 2 ready");
    }

    #[test]
    fn a_workload_counts_its_pods() {
        let deployment = |replicas: Value, ready: Value, reason: &str| {
            json!({
                "spec": {"replicas": replicas},
                "status": {
                    "readyReplicas": ready,
                    "conditions": [{"type": "Progressing", "status": "False", "reason": reason}],
                },
            })
        };
        for (object, health, text) in [
            (
                deployment(json!(4), json!(3), ""),
                Health::Pending,
                "3 of 4 ready",
            ),
            (
                deployment(json!(4), json!(4), ""),
                Health::Good,
                "4 of 4 ready",
            ),
            (
                deployment(json!(null), json!(null), ""),
                Health::Pending,
                "0 of 1 ready",
            ),
            (
                deployment(json!(0), json!(null), ""),
                Health::Off,
                "Scaled to zero",
            ),
            (
                deployment(json!(4), json!(3), "ProgressDeadlineExceeded"),
                Health::Bad,
                "3 of 4 ready",
            ),
        ] {
            check("apps/v1", "Deployment", object, health, text);
        }
        let paused =
            json!({"spec": {"replicas": 1, "paused": true}, "status": {"readyReplicas": 1}});
        check(
            "apps/v1",
            "Deployment",
            paused,
            Health::Good,
            "1 of 1 ready, paused",
        );
        let daemon_set = json!({"status": {"desiredNumberScheduled": 3, "numberReady": 3}});
        check(
            "apps/v1",
            "DaemonSet",
            daemon_set,
            Health::Good,
            "3 of 3 ready",
        );
        check(
            "apps/v1",
            "DaemonSet",
            json!({}),
            Health::Off,
            "No matching nodes",
        );
    }

    #[test]
    fn jobs_show_their_progress() {
        let done =
            |kind: &str| json!({"status": {"conditions": [{"type": kind, "status": "True"}]}});
        let running = json!({"status": {"active": 1, "startTime": "2026-12-30T11:57:00Z"}});
        check(
            "batch/v1",
            "Job",
            done("Complete"),
            Health::Good,
            "Completed",
        );
        check("batch/v1", "Job", done("Failed"), Health::Bad, "Failed");
        check(
            "batch/v1",
            "Job",
            running,
            Health::Pending,
            "Running for 3 minutes",
        );
        check(
            "batch/v1",
            "Job",
            json!({"spec": {"suspend": true}}),
            Health::Off,
            "Suspended",
        );
        let schedule = |status: Value| json!({"spec": {"suspend": false}, "status": status});
        let last = json!({"lastScheduleTime": "2026-12-30T09:00:00Z"});
        check(
            "batch/v1",
            "CronJob",
            schedule(last),
            Health::Good,
            "Last run 3 hours ago",
        );
        check(
            "batch/v1",
            "CronJob",
            schedule(json!({})),
            Health::Pending,
            "No run yet",
        );
    }

    #[test]
    fn the_other_kinds_show_their_most_useful_value() {
        let ready = |status: &str, reason: &str| json!({"status": {"conditions": [{"type": "Ready", "status": status, "reason": reason}]}});
        let mut closed = ready("True", "KubeletReady");
        closed["spec"] = json!({"unschedulable": true});
        check(
            "v1",
            "Node",
            closed,
            Health::Good,
            "Ready, closed for new pods",
        );
        check("v1", "Node", ready("Unknown", ""), Health::Bad, "Not ready");

        let claim = json!({"status": {"phase": "Bound", "capacity": {"storage": "10Gi"}}});
        check(
            "v1",
            "PersistentVolumeClaim",
            claim,
            Health::Good,
            "Bound, 10Gi",
        );
        let waiting = json!({"spec": {"type": "LoadBalancer", "clusterIP": "10.0.0.1"}});
        check(
            "v1",
            "Service",
            waiting,
            Health::Pending,
            "Waiting for an address",
        );
        let secret = json!({"data": {"a": "", "b": ""}});
        check("v1", "Secret", secret, Health::Unknown, "2 keys");
        let autoscaler = json!({"spec": {"minReplicas": 2, "maxReplicas": 9},
                                "status": {"currentReplicas": 3}});
        let text = "3 pods, between 2 and 9";
        check(
            "autoscaling/v2",
            "HorizontalPodAutoscaler",
            autoscaler,
            Health::Good,
            text,
        );

        check(
            "example.com/v1",
            "Shop",
            ready("True", ""),
            Health::Good,
            "Ready",
        );
        check(
            "example.com/v1",
            "Shop",
            ready("False", "NoDatabase"),
            Health::Bad,
            "NoDatabase",
        );
        check("example.com/v1", "Shop", json!({}), Health::Unknown, "");
        // A custom kind can have the name of a built-in kind.
        check(
            "serving.knative.dev/v1",
            "Service",
            ready("True", ""),
            Health::Good,
            "Ready",
        );
        let deleted = json!({"metadata": {"deletionTimestamp": "2026-12-30T12:00:00Z"}});
        check(
            "example.com/v1",
            "Shop",
            deleted,
            Health::Pending,
            "Terminating",
        );
    }
}

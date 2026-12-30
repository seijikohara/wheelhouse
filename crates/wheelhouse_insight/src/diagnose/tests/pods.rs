//! Pods that do not start, that are not ready, or that failed.

use super::*;

#[test]
fn healthy_pods_are_no_problem() {
    let done = with(pod("api-1-b"), json!({"status": {"phase": "Succeeded"}}));
    let deleted = with(
        waiting_pod("api-1-c", "ErrImagePull", ""),
        json!({"metadata": {"deletionTimestamp": JUST_NOW}}),
    );
    assert_healthy(&findings_of([pod("api-1-a"), done, deleted]));
}

fn config_error(message: &str) -> Value {
    waiting_pod("api-1-a", "CreateContainerConfigError", message)
}

#[test]
fn a_missing_object_with_settings() {
    for (kind, message) in [
        ("ConfigMap", "configmap \"settings\" not found"),
        ("Secret", "secret \"settings\" not found"),
    ] {
        let finding = only(findings_of([config_error(message)]));
        assert_eq!(finding.problem, Problem::MissingConfiguration);
        assert_eq!(
            finding.title,
            format!("api cannot start because the {kind} settings does not exist")
        );
        assert!(!finding.explanation.contains("spelling error"));

        // An object with a similar name exists in the namespace.
        let other = object("v1", kind, "setting", json!({}));
        let finding = only(findings_of([config_error(message), other]));
        assert!(
            finding
                .explanation
                .contains("spelling error, because `setting` exists")
        );

        // The similar name in another namespace has no meaning.
        let mut other = object("v1", kind, "setting", json!({}));
        other["metadata"]["namespace"] = "bank".into();
        let finding = only(findings_of([config_error(message), other]));
        assert!(!finding.explanation.contains("spelling error"));
    }
}

#[test]
fn a_missing_key_in_the_settings() {
    let message = "couldn't find key url in ConfigMap shop/settings";
    let settings = |data: Value| object("v1", "ConfigMap", "settings", json!({"data": data}));
    let explanation = |data: Value| {
        let finding = only(findings_of([config_error(message), settings(data)]));
        assert_eq!(
            finding.title,
            "api cannot start because the ConfigMap settings has no key url"
        );
        finding.explanation
    };
    assert!(explanation(json!({"URL": "a"})).contains("because the key `URL` exists"));
    assert!(explanation(json!({"host": "a", "port": "1"})).contains("contains `host` and `port`"));
    assert!(explanation(json!({})).ends_with("the key `url`."));
}

#[test]
fn many_workloads_can_miss_the_same_object() {
    let worker = object(
        "v1",
        "Pod",
        "worker",
        json!({"status": {"phase": "Pending", "containerStatuses": [{
            "name": "app",
            "state": {"waiting": {
                "reason": "CreateContainerConfigError",
                "message": "secret \"db\" not found",
            }},
        }]}}),
    );
    let finding = only(findings_of([
        config_error("secret \"db\" not found"),
        worker,
    ]));
    assert_eq!(
        finding.title,
        "worker and api cannot start because the Secret db does not exist"
    );
    assert_eq!(names(&finding.affected), ["api-1-a", "api"]);
}

/// Creates a pod that waits for its containers, with an event.
fn creating(reason: &str, message: &str, time: &str) -> Vec<Value> {
    let pod = waiting_pod("api-1-a", "ContainerCreating", "");
    vec![event(&pod, reason, message, time), pod]
}

#[test]
fn a_volume_that_a_pod_cannot_use() {
    let missing = "MountVolume.SetUp failed for volume \"tls\" : secret \"shop-tls\" not found";
    let finding = only(findings_of(creating("FailedMount", missing, RECENTLY)));
    assert_eq!(finding.problem, Problem::MissingConfiguration);

    let busy = "Multi-Attach error for volume \"pvc-1\" Volume is already used by pod(s) api-0";
    let finding = only(findings_of(creating("FailedAttachVolume", busy, RECENTLY)));
    assert_eq!(
        finding.title,
        "api waits for a volume that another node uses"
    );

    let other = "MountVolume.MountDevice failed for volume \"pvc-1\" : rpc error: code = Internal";
    let finding = only(findings_of(creating("FailedMount", other, RECENTLY)));
    assert_eq!(finding.title, "api cannot mount a volume");
    assert!(finding.explanation.contains("rpc error"));

    // The other event has the cause.
    let mut objects = creating("FailedMount", missing, RECENTLY);
    let timeout = "Unable to attach or mount volumes: timed out waiting for the condition";
    objects.insert(0, event(&objects[1], "FailedMount", timeout, JUST_NOW));
    let finding = only(findings_of(objects));
    assert_eq!(finding.problem, Problem::MissingConfiguration);
}

#[test]
fn a_pod_without_a_network() {
    let full = "failed to setup network for sandbox: plugin type=\"aws-cni\" failed (add): add cmd: \
                failed to assign an IP address to container";
    let finding = only(findings_of(creating(
        "FailedCreatePodSandBox",
        full,
        RECENTLY,
    )));
    assert_eq!(finding.problem, Problem::PodNetwork);
    assert_eq!(finding.title, "api gets no IP address");

    let other = "failed to setup network for sandbox: plugin type=\"calico\" failed (add): timeout";
    let finding = only(findings_of(creating(
        "FailedCreatePodSandBox",
        other,
        RECENTLY,
    )));
    assert_eq!(finding.title, "api cannot get a network");
}

#[test]
fn a_problem_during_the_start_can_be_over() {
    // The event is old, so only the long time remains as a fact.
    let finding = only(findings_of(creating("FailedMount", "failed", LONG_AGO)));
    assert_eq!(finding.problem, Problem::SlowStart);
    assert_eq!(finding.severity, Severity::Warning);
}

#[test]
fn a_new_pod_gets_time_for_its_start() {
    let since = |time: &str, reason: &str| {
        let mut objects = creating(reason, "failed", JUST_NOW);
        objects[1]["status"]["conditions"][0]["lastTransitionTime"] = time.into();
        findings_of(objects)
    };
    assert_healthy(&since("2026-12-30T11:59:00Z", "FailedMount"));
    assert_eq!(since("2026-12-30T11:58:59Z", "FailedMount").len(), 1);
    assert_healthy(&since("2026-12-30T11:50:00Z", "Pulling"));
    let finding = only(since("2026-12-30T11:49:59Z", "Pulling"));
    assert_eq!(finding.title, "api takes long to start");
}

#[test]
fn a_readiness_gate_that_stays_closed() {
    let gated = |time: &str, reason: &str| {
        let mut pod = pod("api-1-a");
        pod["spec"]["readinessGates"] = json!([{"conditionType": "example.com/balancer"}]);
        merge(
            &mut pod["status"]["conditions"][1],
            json!({"status": "False", "reason": reason, "lastTransitionTime": time}),
        );
        findings_of([pod])
    };
    let finding = only(gated(LONG_AGO, "ReadinessGatesNotReady"));
    assert_eq!(finding.title, "api waits for a readiness gate");
    assert!(finding.explanation.contains("`example.com/balancer`"));
    assert_healthy(&gated(JUST_NOW, "ReadinessGatesNotReady"));
    assert_healthy(&gated(LONG_AGO, "Other"));
}

/// Creates a pod that ended.
fn failed_pod(status: Value) -> Value {
    let mut pod = with(pod("api-1-a"), json!({"status": {"phase": "Failed"}}));
    pod["status"]["conditions"][1]["lastTransitionTime"] = RECENTLY.into();
    merge(&mut pod["status"], status);
    pod
}

fn single(mut pod: Value) -> Value {
    pod["metadata"]
        .as_object_mut()
        .unwrap()
        .remove("ownerReferences");
    pod
}

#[test]
fn a_node_that_was_full_ended_the_pod() {
    for (message, explanation) in [
        (
            "The node was low on resource: memory. Threshold quantity: 100Mi",
            "free memory",
        ),
        (
            "The node was low on resource: ephemeral-storage. Threshold: 1Gi",
            "free disk space",
        ),
        (
            "Pod ephemeral local storage usage exceeds the total limit of containers 1Gi.",
            "more data to the disk than it may",
        ),
        (
            "The node had condition: [DiskPressure].",
            "to protect itself",
        ),
    ] {
        let evicted = failed_pod(json!({"reason": "Evicted", "message": message}));
        let finding = only(findings_of([evicted]));
        assert_eq!(finding.problem, Problem::Evicted);
        assert!(
            finding.explanation.contains(explanation),
            "{}",
            finding.explanation
        );
        assert_eq!(finding.severity, Severity::Warning);
    }
}

#[test]
fn a_replaced_pod_is_no_problem_after_an_hour() {
    let mut evicted = failed_pod(json!({"reason": "Evicted", "message": "x"}));
    evicted["status"]["conditions"][1]["lastTransitionTime"] = "2026-12-30T10:59:59Z".into();
    assert_healthy(&findings_of([evicted.clone(), pod("api-1-b")]));
    // Nothing replaces a pod without a controller.
    let finding = only(findings_of([single(evicted), pod("api-1-b")]));
    assert_eq!(finding.severity, Severity::Critical);
    assert!(steps(&finding).contains("Delete the pod and create it again"));
}

#[test]
fn a_single_pod_that_ended_with_an_error() {
    let ended = |code: i64, reason: &str| {
        let state = json!({"terminated": {"exitCode": code, "reason": reason}});
        single(failed_pod(
            json!({"containerStatuses": [{"name": "app", "state": state}]}),
        ))
    };
    let finding = only(findings_of([ended(1, "Error")]));
    assert_eq!(finding.problem, Problem::FailedPod);
    assert_eq!(finding.title, "api-1-a ended with exit code 1");
    assert!(!finding.logs.unwrap().previous);
    let finding = only(findings_of([ended(137, "OOMKilled")]));
    assert!(finding.explanation.contains("OOMKilled"));

    // The node ended the pod, and no container has an exit code.
    let finding = only(findings_of([single(failed_pod(json!({
        "reason": "Terminated", "message": "Pod was terminated in response to node shutdown.",
        "containerStatuses": [],
    })))]));
    assert_eq!(finding.title, "api-1-a failed on its node");
    assert!(finding.explanation.contains("node shutdown"));
}

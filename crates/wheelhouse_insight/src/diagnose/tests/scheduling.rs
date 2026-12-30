//! Pods without a node.

use super::*;

/// Creates a pod that waits for a node.
fn pending_pod(message: &str) -> Value {
    let mut pod = with(pod("api-1-a"), json!({"spec": {"nodeName": null}}));
    pod["status"] = json!({
        "phase": "Pending",
        "conditions": [{
            "type": "PodScheduled",
            "status": "False",
            "reason": "Unschedulable",
            "message": message,
            "lastTransitionTime": LONG_AGO,
        }],
    });
    pod
}

fn node(name: &str, memory: &str) -> Value {
    global(
        "v1",
        "Node",
        name,
        json!({"status": {"allocatable": {"cpu": "4", "memory": memory}}}),
    )
}

#[test]
fn each_obstacle_has_its_explanation() {
    for (reasons, title, explanation, step) in [
        (
            "3 Insufficient cpu",
            "api does not fit on any node: not enough free CPU",
            "3 do not have enough free CPU",
            "Lower `resources.requests` for `cpu`",
        ),
        (
            "2 Insufficient memory, 1 node(s) were unschedulable",
            "api does not fit on any node: not enough free memory",
            "2 do not have enough free memory and 1 is closed for new pods",
            "kubectl uncordon",
        ),
        (
            "3 Insufficient nvidia.com/gpu",
            "api does not fit on any node: not enough free `nvidia.com/gpu`",
            "enough free `nvidia.com/gpu`",
            "add a node",
        ),
        (
            "3 Too many pods",
            "api finds no node with room for another pod",
            "maximum",
            "Stop",
        ),
        (
            "3 node(s) didn't match Pod's node affinity/selector",
            "api finds no node with the required labels",
            "labels that the pod requires",
            "nodeSelector",
        ),
        (
            "3 node(s) didn't match pod anti-affinity rules",
            "api finds no node that meets its placement rules",
            "stay apart",
            "podAntiAffinity",
        ),
        (
            "3 node(s) didn't match pod affinity rules",
            "api finds no node that meets its placement rules",
            "close to",
            "podAffinity",
        ),
        (
            "3 node(s) didn't match pod topology spread constraints",
            "api finds no node that meets its placement rules",
            "even spread",
            "topologySpreadConstraints",
        ),
        (
            "3 node(s) had volume node affinity conflict",
            "api finds no node that can use its volume",
            "cannot reach the volume",
            "zone of the volume",
        ),
        (
            "3 node(s) exceed max volume count",
            "api finds no node that can use its volume",
            "maximum number of volumes",
            "volumes",
        ),
        (
            "3 node(s) didn't have free ports for the requested pod ports",
            "api finds no node with its host port free",
            "host port",
            "Remove `hostPort`",
        ),
        (
            "3 node(s) had untolerated taint {dedicated: gpu}",
            "api finds no node that accepts it",
            "reserved by the taint `dedicated=gpu`",
            "toleration for `dedicated=gpu`",
        ),
        (
            "3 node(s) had untolerated taint(s)",
            "api finds no node that accepts it",
            "have a taint",
            "Add a toleration",
        ),
        (
            "3 node(s) had untolerated taint {node.kubernetes.io/not-ready: }",
            "api finds no node that is open for new pods",
            "are not ready",
            "Repair the nodes",
        ),
        (
            "3 node(s) had untolerated taint {node.kubernetes.io/disk-pressure: }",
            "api finds no node that is open for new pods",
            "run out of memory, disk space, or processes",
            "Repair the nodes",
        ),
        (
            "3 node(s) are on strike",
            "api cannot be placed on a node",
            "report `node(s) are on strike`",
            "answer of the scheduler",
        ),
    ] {
        let message = format!(
            "0/3 nodes are available: {reasons}. preemption: 0/3 nodes are available: 3 Preemption \
             is not helpful for scheduling."
        );
        let finding = only(findings_of([pending_pod(&message)]));
        assert_eq!(finding.problem, Problem::Unschedulable);
        assert_eq!(finding.title, title);
        let start = "None of the 3 nodes can run the pod: ";
        assert!(
            finding.explanation.starts_with(start),
            "{}",
            finding.explanation
        );
        assert!(
            finding.explanation.contains(explanation),
            "{}",
            finding.explanation
        );
        assert!(steps(&finding).contains(step), "{}", steps(&finding));
    }
}

#[test]
fn a_cluster_can_have_one_node_or_none() {
    let finding = only(findings_of([pending_pod(
        "0/1 nodes are available: 1 Insufficient cpu.",
    )]));
    assert!(
        finding
            .explanation
            .starts_with("The only node cannot run the pod: it does not have enough free CPU.")
    );
    let finding = only(findings_of([pending_pod(
        "no nodes available to schedule pods",
    )]));
    assert_eq!(
        finding.title,
        "api waits for a node, but the cluster has none"
    );
}

#[test]
fn an_unknown_answer_of_the_scheduler_is_quoted() {
    let finding = only(findings_of([pending_pod("the moon is full")]));
    assert!(
        finding
            .explanation
            .ends_with("no node for the pod: the moon is full.")
    );
    let finding = only(findings_of([pending_pod("")]));
    assert!(finding.explanation.ends_with("it reported no reason."));
}

#[test]
fn a_request_can_be_larger_than_every_node() {
    let mut pod = pending_pod("0/1 nodes are available: 1 Insufficient memory.");
    pod["spec"]["containers"][0]["resources"] = json!({"requests": {"memory": "8Gi"}});
    let finding = only(findings_of([pod.clone(), node("node-1", "4Gi")]));
    assert!(
        finding.explanation.ends_with(
            "The pod requests 8Gi of memory, and even the largest node has only 4Gi in total."
        ),
        "{}",
        finding.explanation
    );
    let finding = only(findings_of([
        pod,
        node("node-1", "4Gi"),
        node("node-2", "8Gi"),
    ]));
    assert!(
        finding
            .explanation
            .ends_with("The pod requests 8Gi of memory.")
    );
}

#[test]
fn the_required_labels_belong_to_the_explanation() {
    let message = "0/2 nodes are available: 2 node(s) didn't match Pod's node affinity/selector.";
    let pod = with(
        pending_pod(message),
        json!({"spec": {"nodeSelector": {"disk": "ssd"}}}),
    );
    let finding = only(findings_of([pod]));
    assert!(
        finding
            .explanation
            .ends_with("requires a node with `disk=ssd`.")
    );
}

fn with_claim(pod: Value) -> Value {
    let volume = json!({"name": "data", "persistentVolumeClaim": {"claimName": "data"}});
    with(pod, json!({"spec": {"volumes": [volume]}}))
}

#[test]
fn a_pod_whose_claim_does_not_exist() {
    let missing = "persistentvolumeclaim \"data\" not found";
    let finding = only(findings_of([with_claim(pending_pod(missing))]));
    assert_eq!(finding.problem, Problem::Volume);
    assert_eq!(
        finding.title,
        "api waits for the claim data, which does not exist"
    );

    let deleted = "persistentvolumeclaim \"data\" is being deleted";
    let finding = only(findings_of([with_claim(pending_pod(deleted))]));
    assert_eq!(finding.problem, Problem::Unschedulable);
}

#[test]
fn the_finding_about_the_claim_contains_the_pod() {
    let message = "0/1 nodes are available: pod has unbound immediate PersistentVolumeClaims.";
    let pod = with_claim(pending_pod(message));
    let claim = object(
        "v1",
        "PersistentVolumeClaim",
        "data",
        json!({"spec": {"storageClassName": "fast"}, "status": {"phase": "Pending"}}),
    );
    let finding = only(findings_of([pod.clone(), claim]));
    assert_eq!(finding.problem, Problem::UnboundClaim);
    assert_eq!(
        finding.severity,
        Severity::Critical,
        "a pod waits for the claim"
    );
    assert_eq!(names(&finding.affected), ["api-1-a"]);

    // Without a finding about the claim, the pod has its own one.
    let finding = only(findings_of([pod]));
    assert_eq!(finding.title, "api waits for its storage");
    assert!(steps(&finding).contains("the claim `data`"));
}

#[test]
fn a_pod_that_will_get_a_node_is_not_broken() {
    let message = "0/1 nodes are available: 1 Insufficient cpu.";
    // A cluster needs some time to add a node.
    let mut new = pending_pod(message);
    new["status"]["conditions"][0]["lastTransitionTime"] = "2026-12-30T11:59:00Z".into();
    assert_healthy(&findings_of([new]));
    // The scheduler stops other pods for this pod.
    let nominated = json!({"status": {"nominatedNodeName": "node-1"}});
    assert_healthy(&findings_of([with(pending_pod(message), nominated)]));
    // A person or a queue holds the pod.
    let mut gated = pending_pod(message);
    gated["status"]["conditions"][0]["reason"] = "SchedulingGated".into();
    assert_healthy(&findings_of([gated]));
}

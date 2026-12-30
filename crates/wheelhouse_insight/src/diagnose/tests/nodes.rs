//! Nodes.

use super::*;

fn node(kind: &str, status: &str, message: &str, time: &str) -> Value {
    let condition = json!({
        "type": kind, "status": status, "reason": "Reason", "message": message,
        "lastTransitionTime": time,
    });
    global(
        "v1",
        "Node",
        "node-1",
        json!({"status": {"conditions": [condition]}}),
    )
}

#[test]
fn a_node_that_is_not_ready() {
    for (status, message, title) in [
        (
            "Unknown",
            "Kubelet stopped posting node status.",
            "node-1 does not answer",
        ),
        (
            "False",
            "container runtime network not ready: cni plugin not initialized",
            "node-1 is not ready: its pod network does not work",
        ),
        ("False", "PLEG is not healthy", "node-1 is not ready"),
    ] {
        let finding = only(findings(&[node("Ready", status, message, LONG_AGO)]));
        assert_eq!(finding.problem, Problem::NodeNotReady);
        assert_eq!(finding.severity, Severity::Critical);
        assert_eq!(finding.title, title);
        assert!(finding.since.is_some());
    }
}

#[test]
fn healthy_new_and_closed_nodes_are_no_problem() {
    let mut closed = node("Ready", "True", "kubelet is posting ready status", LONG_AGO);
    closed["spec"] = json!({"unschedulable": true});
    assert_healthy(&findings(&[closed]));
    assert_healthy(&findings(&[node("Ready", "False", "starting", JUST_NOW)]));
    assert_healthy(&findings(&[global("v1", "Node", "node-1", json!({}))]));
}

#[test]
fn the_pods_of_a_broken_node_belong_to_its_finding() {
    let node = node("Ready", "Unknown", "", LONG_AGO);
    let broken = waiting_pod("api-1-a", "ErrImagePull", "");
    let mut elsewhere = waiting_pod("api-1-b", "ErrImagePull", "");
    elsewhere["spec"]["nodeName"] = "node-2".into();
    let all = findings_of([node, broken, elsewhere]);
    let affected: Vec<_> = all
        .iter()
        .map(|finding| (finding.problem, names(&finding.affected)))
        .collect();
    assert_eq!(
        affected,
        [
            (Problem::NodeNotReady, vec!["api-1-a"]),
            (Problem::ImagePull, vec!["api-1-b"]),
        ]
    );
}

#[test]
fn a_node_under_pressure() {
    for (kind, title, severity) in [
        (
            "MemoryPressure",
            "node-1 is low on memory",
            Severity::Warning,
        ),
        (
            "DiskPressure",
            "node-1 is low on disk space",
            Severity::Warning,
        ),
        (
            "PIDPressure",
            "node-1 runs too many processes",
            Severity::Warning,
        ),
        (
            "NetworkUnavailable",
            "node-1 has no pod network",
            Severity::Critical,
        ),
    ] {
        let finding = only(findings(&[node(kind, "True", "x", LONG_AGO)]));
        assert_eq!(
            (finding.title.as_str(), finding.severity),
            (title, severity)
        );
        assert_healthy(&findings(&[node(kind, "False", "x", LONG_AGO)]));
        assert_healthy(&findings(&[node(kind, "Unknown", "x", LONG_AGO)]));
    }
}

//! Workloads without pods, and updates that do not finish.

use super::*;

fn condition(kind: &str, status: &str, reason: &str, message: &str) -> Value {
    json!({
        "type": kind, "status": status, "reason": reason, "message": message,
        "lastTransitionTime": LONG_AGO,
    })
}

fn deployment_with(changes: Value) -> Value {
    with(deployment().remove(0), changes)
}

fn rejected(message: &str) -> Value {
    let condition = condition("ReplicaFailure", "True", "FailedCreate", message);
    deployment_with(json!({"status": {"replicas": 0, "conditions": [condition]}}))
}

#[test]
fn each_rejection_has_its_explanation() {
    for (message, title, explanation) in [
        (
            "pods \"api-1-a\" is forbidden: exceeded quota: team, requested: cpu=2, used: cpu=9, \
             limited: cpu=10",
            "api cannot create pods: the quota is used up",
            "The new pod requests `cpu=2`, but `cpu=9` of `cpu=10` is already in use.",
        ),
        (
            "pods \"api-1-a\" is forbidden: failed quota: team: must specify limits.cpu for: app",
            "api cannot create pods: the quota needs resource settings",
            "must specify limits.cpu",
        ),
        (
            "pods \"api-1-a\" is forbidden: violates PodSecurity \"restricted:latest\": \
             allowPrivilegeEscalation != false",
            "api cannot create pods: the security rules forbid them",
            "the security level `restricted:latest`, and the pod breaks the rule: \
             allowPrivilegeEscalation != false.",
        ),
        (
            "pods \"api-1-a\" is forbidden: error looking up service account shop/robot: \
             serviceaccount \"robot\" not found",
            "api cannot create pods: the ServiceAccount does not exist",
            "`robot`",
        ),
        (
            "Internal error occurred: failed calling webhook \"check.example.com\": failed to call \
             webhook: connection refused",
            "api cannot create pods: a webhook does not answer",
            "`check.example.com`",
        ),
        (
            "admission webhook \"policy.example.com\" denied the request: no owner label",
            "api cannot create pods: a rule of the cluster rejects them",
            "no owner label",
        ),
        (
            "Pod \"api-1-a\" is invalid",
            "api cannot create pods",
            "is invalid",
        ),
    ] {
        let finding = only(findings(&[rejected(message)]));
        assert_eq!(finding.problem, Problem::RejectedPods);
        assert_eq!(finding.severity, Severity::Critical);
        assert_eq!(finding.title, title);
        assert!(
            finding.explanation.contains(explanation),
            "{}",
            finding.explanation
        );
    }
}

#[test]
fn a_workload_without_a_condition_reports_the_rejection_in_an_event() {
    let set = |existing: i64| {
        object(
            "apps/v1",
            "StatefulSet",
            "db",
            json!({"spec": {"replicas": 2}, "status": {"replicas": existing}}),
        )
    };
    let failure = |time: &str| event(&set(0), "FailedCreate", "exceeded quota: team, x", time);
    let finding = only(findings(&[set(1), failure(RECENTLY)]));
    assert_eq!(finding.title, "db cannot create pods: the quota is used up");
    assert!(has_event(&finding, "FailedCreate"));
    // The pods exist now, or the event is old.
    assert_healthy(&findings(&[set(2), failure(RECENTLY)]));
    assert_healthy(&findings(&[set(1), failure(LONG_AGO)]));
}

#[test]
fn an_update_that_does_not_finish() {
    let stuck = condition(
        "Progressing",
        "False",
        "ProgressDeadlineExceeded",
        "timed out",
    );
    let status = |available: &str| {
        let available = condition("Available", available, "", "");
        json!({"status": {
            "updatedReplicas": 1, "availableReplicas": 2, "conditions": [stuck, available],
        }, "spec": {"replicas": 3}})
    };
    let finding = only(findings(&[deployment_with(status("True"))]));
    assert_eq!(finding.problem, Problem::StuckRollout);
    assert_eq!(finding.severity, Severity::Warning);
    assert!(finding.explanation.contains("no progress for 10 minutes"));
    assert!(
        finding
            .explanation
            .contains("1 of 3 pods have the new version, and 2 pods")
    );
    let finding = only(findings(&[deployment_with(status("False"))]));
    assert_eq!(finding.severity, Severity::Critical);

    // The finding about the pod already explains the cause.
    let mut objects = deployment();
    objects[0] = deployment_with(status("False"));
    objects.push(waiting_pod("api-1-a", "ErrImagePull", ""));
    let finding = only(findings(&objects));
    assert_eq!(finding.problem, Problem::ImagePull);
    assert!(has_field(
        &finding,
        "[Progressing].reason",
        "ProgressDeadlineExceeded"
    ));
}

#[test]
fn normal_states_of_workloads_are_no_problem() {
    // An update is in progress.
    let progress = condition("Progressing", "True", "ReplicaSetUpdated", "");
    let unavailable = condition("Available", "False", "MinimumReplicasUnavailable", "");
    let updating = json!({
        "spec": {"replicas": 3},
        "status": {"replicas": 4, "updatedReplicas": 1, "conditions": [progress, unavailable]},
    });
    assert_healthy(&findings(&[deployment_with(updating)]));
    // A person turned the workload off, and the old conditions remain.
    let mut off = rejected("exceeded quota: team");
    off["spec"]["replicas"] = 0.into();
    assert_healthy(&findings(&[off]));
    assert_healthy(&findings(&deployment()));
    // No node matches the DaemonSet.
    let status = json!({"status": {"desiredNumberScheduled": 0, "currentNumberScheduled": 0}});
    assert_healthy(&findings(&[object(
        "apps/v1",
        "DaemonSet",
        "agent",
        status,
    )]));
}

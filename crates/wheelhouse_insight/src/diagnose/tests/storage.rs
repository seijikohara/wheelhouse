//! Claims for volumes.

use super::*;

fn claim(phase: &str, spec: Value) -> Value {
    object(
        "v1",
        "PersistentVolumeClaim",
        "data",
        json!({"spec": spec, "status": {"phase": phase}}),
    )
}

fn class(name: &str, is_default: bool) -> Value {
    let default = json!({"storageclass.kubernetes.io/is-default-class": is_default.to_string()});
    global(
        "storage.k8s.io/v1",
        "StorageClass",
        name,
        json!({"metadata": {"annotations": default}}),
    )
}

fn fast() -> Value {
    json!({"storageClassName": "fast"})
}

#[test]
fn a_claim_whose_class_does_not_exist() {
    let finding = only(findings(&[claim("Pending", fast()), class("fats", false)]));
    assert_eq!(finding.problem, Problem::UnboundClaim);
    assert_eq!(finding.severity, Severity::Warning);
    assert_eq!(
        finding.title,
        "data gets no volume: the StorageClass fast does not exist"
    );
    assert!(finding.explanation.contains("because `fats` exists"));
    // The claim waits for its first pod, which is normal.
    assert_healthy(&findings(&[claim("Pending", fast()), class("fast", false)]));
    assert_healthy(&findings(&[claim("Bound", fast())]));
}

#[test]
fn a_claim_without_a_class_needs_a_default() {
    let finding = only(findings(&[
        claim("Pending", json!({})),
        class("fast", false),
    ]));
    assert_eq!(
        finding.title,
        "data gets no volume: the cluster has no default StorageClass"
    );
    assert_healthy(&findings(&[
        claim("Pending", json!({})),
        class("fast", true),
    ]));
}

#[test]
fn a_storage_provider_that_fails() {
    let claim = claim("Pending", fast());
    let message = "failed to provision volume with StorageClass \"fast\": quota exceeded";
    let failure = event(&claim, "ProvisioningFailed", message, RECENTLY);
    let finding = only(findings(&[claim.clone(), class("fast", false), failure]));
    assert_eq!(
        finding.title,
        "data gets no volume: the storage provider reports an error"
    );
    assert!(finding.explanation.contains("quota exceeded"));

    let waiting = event(
        &claim,
        "WaitForFirstConsumer",
        "waiting for first consumer",
        RECENTLY,
    );
    assert_healthy(&findings(&[claim, class("fast", false), waiting]));
}

#[test]
fn a_storage_driver_that_does_not_answer() {
    let since = |time: &str| {
        let mut claim = claim("Pending", fast());
        claim["metadata"]["creationTimestamp"] = time.into();
        let message = "Waiting for a volume to be created by the external provisioner";
        let request = event(&claim, "ExternalProvisioning", message, JUST_NOW);
        findings(&[claim, class("fast", false), request])
    };
    let finding = only(since("2026-12-30T11:54:59Z"));
    assert_eq!(
        finding.title,
        "data gets no volume: the storage driver does not answer"
    );
    assert_healthy(&since("2026-12-30T11:55:00Z"));
}

#[test]
fn a_claim_without_a_matching_volume() {
    let claim = claim("Pending", json!({"storageClassName": ""}));
    let message = "no persistent volumes available for this claim and no storage class is set";
    let failure = event(&claim, "FailedBinding", message, RECENTLY);
    let finding = only(findings(&[claim.clone(), failure]));
    assert_eq!(finding.title, "data gets no volume: no free volume matches");
    // Without an event, the cluster did not try to find a volume yet.
    assert_healthy(&findings(&[claim]));
}

#[test]
fn a_claim_that_lost_its_volume() {
    let finding = only(findings(&[claim("Lost", json!({"volumeName": "pv-1"}))]));
    assert_eq!(finding.title, "data lost its volume");
    assert_eq!(finding.severity, Severity::Critical);
    assert!(finding.explanation.contains("`pv-1`"));
}

//! Autoscalers, certificates, and deletions.

use base64ct::{Base64, Encoding as _};

use super::*;

fn autoscaler(kind: &str, reason: &str, message: &str, time: &str) -> Value {
    let condition = json!({
        "type": kind, "status": "False", "reason": reason, "message": message,
        "lastTransitionTime": time,
    });
    object(
        "autoscaling/v2",
        "HorizontalPodAutoscaler",
        "api-scaler",
        json!({
            "spec": {"scaleTargetRef": {"apiVersion": "apps/v1", "kind": "Deployment", "name": "api"}},
            "status": {"conditions": [condition]},
        }),
    )
}

#[test]
fn each_failure_of_an_autoscaler_has_its_explanation() {
    for (kind, reason, message, title) in [
        (
            "AbleToScale",
            "FailedGetScale",
            "the HPA controller was unable to get the target's current scale: \
             deployments.apps \"api\" not found",
            "api-scaler cannot find its workload",
        ),
        (
            "AbleToScale",
            "FailedUpdateScale",
            "the HPA controller was unable to update the target scale: forbidden",
            "api-scaler cannot change the number of pods",
        ),
        (
            "ScalingActive",
            "FailedGetResourceMetric",
            "the HPA was unable to compute the replica count: failed to get cpu utilization: \
             missing request for cpu in container app of Pod api-1-a",
            "api-scaler cannot calculate the load: a resource request is missing",
        ),
        (
            "ScalingActive",
            "FailedGetResourceMetric",
            "unable to fetch metrics from resource metrics API: the server could not find the \
             requested resource (get pods.metrics.k8s.io)",
            "api-scaler gets no CPU or memory metrics",
        ),
        (
            "ScalingActive",
            "AmbiguousSelector",
            "pods by selector app=api are controlled by multiple HPAs",
            "api-scaler cannot tell which pods belong to its workload",
        ),
        (
            "ScalingActive",
            "FailedGetExternalMetric",
            "unable to get external metric shop/queue",
            "api-scaler cannot read its metrics",
        ),
    ] {
        let finding = only(findings_of([autoscaler(kind, reason, message, LONG_AGO)]));
        assert_eq!(finding.problem, Problem::Autoscaler);
        assert_eq!(finding.title, title);
        assert_healthy(&findings_of([autoscaler(kind, reason, message, JUST_NOW)]));
    }
}

#[test]
fn an_autoscaler_without_work_is_no_problem() {
    let message = "scaling is disabled since the replica count of the target is zero";
    let off = autoscaler("ScalingActive", "ScalingDisabled", message, LONG_AGO);
    assert_healthy(&findings_of([off]));
    // The autoscaler reached its limit, which can be the intention.
    let mut limited = autoscaler("ScalingLimited", "TooManyReplicas", "", LONG_AGO);
    limited["status"]["conditions"][0]["status"] = "True".into();
    assert_healthy(&findings_of([limited]));
}

#[test]
fn an_autoscaler_gets_no_metrics_from_broken_pods() {
    let message = "did not receive metrics for targeted pods (pods might be unready)";
    let finding = only(findings_of([
        autoscaler(
            "ScalingActive",
            "FailedGetResourceMetric",
            message,
            LONG_AGO,
        ),
        waiting_pod("api-1-a", "ErrImagePull", ""),
    ]));
    assert_eq!(finding.problem, Problem::ImagePull);
}

/// A certificate that is valid from 2026-12-30T15:22:07Z for 90 days.
const VALID_90_DAYS: &[u8] = include_bytes!("certificates/valid-90-days.pem");

/// A certificate that is valid from 2026-12-30T15:22:07Z for one day.
const VALID_1_DAY: &[u8] = include_bytes!("certificates/valid-1-day.pem");

fn certificate(pem: &[u8]) -> Value {
    let data = json!({"tls.crt": Base64::encode_string(pem)});
    object(
        "v1",
        "Secret",
        "shop-tls",
        json!({"type": "kubernetes.io/tls", "data": data}),
    )
}

fn findings_at(objects: &[Value], now: &str) -> Vec<Finding> {
    let snapshot = Snapshot::new(objects).with_complete_kinds(DIAGNOSED_KINDS);
    let findings = diagnose(&snapshot, now.parse().unwrap());
    findings.iter().for_each(check_style);
    findings
}

#[test]
fn a_certificate_that_expired_or_that_expires_soon() {
    let secret = certificate(VALID_90_DAYS);
    let title = |now: &str| {
        let finding = only(findings_at(std::slice::from_ref(&secret), now));
        assert_eq!(finding.problem, Problem::Certificate);
        assert_eq!(finding.severity, Severity::Warning);
        finding.title
    };
    assert_eq!(title("2026-12-30T12:22:07Z"), "shop-tls is not valid yet");
    assert_eq!(title("2027-03-16T15:22:07Z"), "shop-tls expires in 14 days");
    assert_eq!(title("2027-04-01T15:22:07Z"), "shop-tls expired 2 days ago");
    for now in [
        "2026-12-30T15:22:07Z",
        "2027-02-01T00:00:00Z",
        "2027-03-16T15:22:06Z",
    ] {
        assert_healthy(&findings_at(std::slice::from_ref(&secret), now));
    }
}

#[test]
fn a_certificate_with_a_short_life_expires_later_in_its_life() {
    let secret = [certificate(VALID_1_DAY)];
    assert_healthy(&findings_at(&secret, "2026-12-31T10:00:00Z"));
    let finding = only(findings_at(&secret, "2026-12-31T12:00:00Z"));
    assert_eq!(finding.title, "shop-tls expires in 3 hours");
}

#[test]
fn an_expired_certificate_of_an_ingress_is_urgent() {
    let ingress = object(
        "networking.k8s.io/v1",
        "Ingress",
        "shop",
        json!({"spec": {"tls": [{"secretName": "shop-tls"}]}}),
    );
    let objects = [certificate(VALID_90_DAYS), ingress];
    let finding = only(findings_at(&objects, "2027-04-01T00:00:00Z"));
    assert_eq!(finding.severity, Severity::Critical);
    assert_eq!(names(&finding.affected), ["shop"]);
}

#[test]
fn a_certificate_that_is_not_readable_gives_no_finding() {
    for data in [
        json!({}),
        json!({"tls.crt": ""}),
        json!({"tls.crt": "%"}),
        json!({"tls.crt": 1}),
    ] {
        let secret = json!({"type": "kubernetes.io/tls", "data": data});
        assert_healthy(&findings(&[object("v1", "Secret", "shop-tls", secret)]));
    }
    // Another type of Secret can contain any text.
    let mut other = certificate(VALID_90_DAYS);
    other["type"] = "Opaque".into();
    assert_healthy(&findings_at(&[other], "2027-04-01T00:00:00Z"));
}

fn deleted(object: Value, finalizers: Value) -> Value {
    let metadata = json!({"deletionTimestamp": LONG_AGO, "finalizers": finalizers});
    with(object, json!({"metadata": metadata}))
}

#[test]
fn each_blocked_deletion_has_its_explanation() {
    let claim = object("v1", "PersistentVolumeClaim", "data", json!({}));
    let volume = global("v1", "PersistentVolume", "data", json!({}));
    let settings = object("v1", "ConfigMap", "data", json!({}));
    for (object, finalizer, explanation) in [
        (
            &settings,
            "example.com/cleanup",
            "The controller behind the finalizer `example.com/cleanup`",
        ),
        (
            &claim,
            "kubernetes.io/pvc-protection",
            "A pod still uses the claim",
        ),
        (
            &volume,
            "kubernetes.io/pv-protection",
            "A claim still uses the volume",
        ),
        (
            &settings,
            "foregroundDeletion",
            "Kubernetes first deletes the objects that it owns",
        ),
    ] {
        let finding = only(findings(&[deleted(object.clone(), json!([finalizer]))]));
        assert_eq!(finding.problem, Problem::StuckDeletion);
        assert_eq!(finding.title, "data waits for its deletion");
        assert!(
            finding.explanation.contains(explanation),
            "{}",
            finding.explanation
        );

        // The deletion only started, or nobody deleted the object.
        let mut new = deleted(object.clone(), json!([finalizer]));
        new["metadata"]["deletionTimestamp"] = RECENTLY.into();
        assert_healthy(&findings(&[new]));
        let kept = json!({"metadata": {"finalizers": [finalizer]}});
        assert_healthy(&findings(&[with(object.clone(), kept)]));
    }
}

#[test]
fn a_protected_claim_shows_its_pods() {
    let claim = object("v1", "PersistentVolumeClaim", "data", json!({}));
    let volume = json!({"persistentVolumeClaim": {"claimName": "data"}});
    let user = with(pod("api-1-a"), json!({"spec": {"volumes": [volume]}}));
    let finding = only(findings_of([
        deleted(claim, json!(["kubernetes.io/pvc-protection"])),
        user,
        pod("api-1-b"),
    ]));
    assert_eq!(names(&finding.affected), ["api-1-a"]);
}

#[test]
fn a_pod_that_does_not_stop() {
    let finding = only(findings_of([deleted(pod("api-1-a"), json!([]))]));
    assert_eq!(finding.title, "api-1-a does not stop");
    // The finding about the node explains the cause.
    let condition = json!({"type": "Ready", "status": "Unknown"});
    let node = global(
        "v1",
        "Node",
        "node-1",
        json!({"status": {"conditions": [condition]}}),
    );
    let finding = only(findings_of([deleted(pod("api-1-a"), json!([])), node]));
    assert_eq!(finding.problem, Problem::NodeNotReady);
}

#[test]
fn a_namespace_that_does_not_disappear() {
    let namespace = |kind: &str, message: &str| {
        let condition = json!({"type": kind, "status": "True", "message": message});
        deleted(
            global(
                "v1",
                "Namespace",
                "old",
                json!({"status": {"conditions": [condition]}}),
            ),
            json!(null),
        )
    };
    let discovery = "Discovery failed for some groups, 1 failing: metrics.k8s.io/v1beta1";
    let finding = only(findings(&[namespace(
        "NamespaceDeletionDiscoveryFailure",
        discovery,
    )]));
    assert!(steps(&finding).contains("kubectl get apiservices"));

    let remaining = "Some content in the namespace has finalizers remaining: x in 1 resource";
    let finding = only(findings(&[namespace(
        "NamespaceFinalizersRemaining",
        remaining,
    )]));
    assert!(finding.explanation.contains("finalizers remaining"));

    let finding = only(findings(&[namespace("Other", "")]));
    assert!(finding.explanation.contains("did not report the reason"));
}

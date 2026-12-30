//! Images that a node cannot download.

use super::*;

#[test]
fn each_answer_of_the_registry_has_its_explanation() {
    let not_found = "failed to pull and unpack image \"docker.io/shop/api:1\": failed to resolve \
                     image: docker.io/shop/api:1: not found";
    for (reason, message, label, step) in [
        (
            "ImagePullBackOff",
            not_found,
            ": the image does not exist",
            "tags in the registry",
        ),
        (
            "ErrImagePull",
            "pull access denied, repository does not exist or may require authorization: \
             server message: insufficient_scope: authorization failed",
            ": access denied",
            "imagePullSecrets",
        ),
        (
            "ErrImagePull",
            "failed to authorize: failed to fetch anonymous token: 401 Unauthorized",
            ": access denied",
            "imagePullSecrets",
        ),
        (
            "ErrImagePull",
            "429 Too Many Requests - Server message: toomanyrequests: You have reached your pull \
             rate limit",
            ": the download limit is reached",
            "limit is then higher",
        ),
        (
            "ErrImagePull",
            "no match for platform in manifest: not found",
            ": wrong type of processor",
            "architecture",
        ),
        (
            "ErrImagePull",
            "failed to do request: tls: failed to verify certificate: x509: certificate signed by \
             unknown authority",
            ": the connection is not secure",
            "certificate of the registry",
        ),
        (
            "ErrImagePull",
            "dial tcp: lookup registry.example on 10.0.0.2:53: no such host",
            ": the registry does not answer",
            "host name",
        ),
        (
            "RegistryUnavailable",
            "",
            ": the registry does not answer",
            "host name",
        ),
        (
            "ErrImagePull",
            "write /var/lib/containerd/x: no space left on device",
            ": the disk of the node is full",
            "larger disk",
        ),
        (
            "InvalidImageName",
            "couldn't parse image name \"shop/API\"",
            ": the name is not valid",
            "lower-case",
        ),
        (
            "ErrImageNeverPull",
            "",
            ": the node does not have the image",
            "IfNotPresent",
        ),
        (
            "SignatureValidationFailed",
            "",
            ": the signature is not valid",
            "signs",
        ),
        ("ErrImagePull", "unexpected EOF", "", "spelling"),
        ("ImageInspectError", "", "", "spelling"),
    ] {
        let finding = only(findings_of([waiting_pod("api-1-a", reason, message)]));
        assert_eq!(finding.problem, Problem::ImagePull);
        assert_eq!(finding.title, format!("api cannot pull its image{label}"));
        assert!(steps(&finding).contains(step), "{}", steps(&finding));
        assert!(has_field(&finding, "].image", "shop/api:1"));
        assert_eq!(finding.logs, None);
    }
}

#[test]
fn an_event_has_the_answer_that_the_state_does_not_have() {
    let pod = waiting_pod(
        "api-1-a",
        "ImagePullBackOff",
        "Back-off pulling image \"shop/api:1\"",
    );
    let failed = |image: &str, time: &str| {
        let message = format!("Failed to pull image \"{image}\": {image}: not found");
        event(&pod, "Failed", &message, time)
    };
    let title = |event: Value| only(findings_of([pod.clone(), event])).title;
    let known = "api cannot pull its image: the image does not exist";
    assert_eq!(title(failed("shop/api:1", RECENTLY)), known);
    // The events of an earlier image, and of an earlier problem, have no meaning.
    assert_eq!(
        title(failed("shop/api:0", RECENTLY)),
        "api cannot pull its image"
    );
    assert_eq!(
        title(failed("shop/api:1", LONG_AGO)),
        "api cannot pull its image"
    );
}

#[test]
fn the_credentials_of_the_pod_belong_to_the_explanation() {
    let pod = waiting_pod(
        "api-1-a",
        "ErrImagePull",
        "unauthorized: authentication required",
    );
    let finding = only(findings_of([pod.clone()]));
    assert!(
        finding
            .explanation
            .contains("The pod has no `imagePullSecrets`")
    );
    let pod = with(
        pod,
        json!({"spec": {"imagePullSecrets": [{"name": "registry"}]}}),
    );
    let finding = only(findings_of([pod]));
    assert!(
        finding
            .explanation
            .contains("the credentials in `registry`")
    );
}

#[test]
fn a_pod_that_downloads_its_image_is_not_broken() {
    let mut pod = waiting_pod("api-1-a", "ContainerCreating", "");
    pod["status"]["conditions"][0]["lastTransitionTime"] = JUST_NOW.into();
    assert_healthy(&findings_of([pod]));
}

#[test]
fn many_pods_with_one_cause_give_one_finding() {
    let pods = (0..20).map(|number| waiting_pod(&format!("api-1-{number}"), "ErrImagePull", ""));
    let finding = only(findings_of(pods));
    assert_eq!(finding.affected.len(), 20);
}

#[test]
fn a_problem_is_less_urgent_if_other_pods_do_the_work() {
    let broken = waiting_pod("api-1-a", "ErrImagePull", "");
    let finding = only(findings_of([broken.clone()]));
    assert_eq!(finding.severity, Severity::Critical);
    let finding = only(findings_of([broken, pod("api-1-b")]));
    assert_eq!(finding.severity, Severity::Warning);
}

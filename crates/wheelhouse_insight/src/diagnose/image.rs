//! The explanation of failed image downloads.

use serde_json::Value;

use super::{
    Diagnosis, Draft, EVENT_VALIDITY, list, pod::Container, quote, start::waiting_message,
};
use crate::{
    ObjectRef, Problem,
    object::{items, text},
};

/// The registry of an image without a host in its name.
const DEFAULT_REGISTRY: &str = "docker.io";

/// Returns whether a reason of the state `waiting` is about the image.
pub(super) fn is_image_reason(reason: &str) -> bool {
    matches!(
        reason,
        "ErrImagePull"
            | "ImagePullBackOff"
            | "InvalidImageName"
            | "ErrImageNeverPull"
            | "ImageInspectError"
            | "RegistryUnavailable"
            | "SignatureValidationFailed"
    )
}

/// The type of a failure, and its explanation.
struct Failure {
    /// The end of the title.
    label: &'static str,
    explanation: String,
    steps: Vec<String>,
}

impl<'a> Diagnosis<'_, 'a> {
    pub(super) fn image_failure(
        &self,
        pod: &'a Value,
        workload: ObjectRef,
        container: &Container<'a>,
        reason: &str,
    ) -> Draft {
        let image = container.image();
        // Older versions of the kubelet report the answer of the registry only in an
        // event.
        let quoted_image = format!("\"{image}\"");
        let event = self.snapshot.events(pod).find(|event| {
            event.reason == "Failed"
                && event.message.starts_with("Failed to pull image")
                && event.message.contains(&quoted_image)
                && !self.is_older(event.last_seen, EVENT_VALIDITY)
        });
        let message = waiting_message(container.status);
        let answer = format!("{message} {}", event.map_or("", |event| event.message));
        let failure = self.explain_pull(pod, image, reason, &answer);
        let predicate = if failure.label.is_empty() {
            "cannot pull its image".to_owned()
        } else {
            format!("cannot pull its image: {}", failure.label)
        };
        let severity = self.severity(&workload);
        container
            .title(Draft::new(
                Problem::ImagePull,
                severity,
                workload,
                predicate,
                failure.explanation,
            ))
            .cause(image)
            .field(pod, container.spec_path("image"), &container.spec["image"])
            .field(
                pod,
                container.status_path("state.waiting.reason"),
                &container.status["state"]["waiting"]["reason"],
            )
            .field(
                pod,
                container.status_path("state.waiting.message"),
                &container.status["state"]["waiting"]["message"],
            )
            .event(pod, event)
            .steps(failure.steps)
    }

    fn explain_pull(&self, pod: &'a Value, image: &str, reason: &str, answer: &str) -> Failure {
        let lower = answer.to_lowercase();
        let has = |parts: &[&str]| parts.iter().any(|part| lower.contains(part));
        let failure = |label, explanation: String, steps: &[&str]| Failure {
            label,
            explanation,
            steps: steps.iter().map(|step| (*step).to_owned()).collect(),
        };
        let registry = registry(image);
        if reason == "InvalidImageName"
            || has(&["invalid reference format", "couldn't parse image"])
        {
            return failure(
                "the name is not valid",
                format!("`{image}` does not have the form of an image name."),
                &[
                    "Correct `image` to the form `registry/repository:tag`. The repository has only \
                   lower-case letters.",
                ],
            );
        }
        if reason == "ErrImageNeverPull" {
            return failure(
                "the node does not have the image",
                format!(
                    "The container has `imagePullPolicy: Never`, and the node does not contain \
                     `{image}`."
                ),
                &["Set `imagePullPolicy` to `IfNotPresent`, or load the image onto the node."],
            );
        }
        if reason == "SignatureValidationFailed" {
            return failure(
                "the signature is not valid",
                format!("The node checked the signature of `{image}` and rejected the image."),
                &["Check that the build signs the image with the key that the cluster expects."],
            );
        }
        if has(&["toomanyrequests", "too many requests", "rate limit"]) {
            return failure(
                "the download limit is reached",
                format!(
                    "The registry `{registry}` limits the number of downloads, and the cluster \
                     reached the limit."
                ),
                &[
                    "Add credentials for the registry in `imagePullSecrets`, because the limit is \
                     then higher.",
                    "Or wait, because Kubernetes tries again.",
                ],
            );
        }
        if has(&["no match for platform", "no matching manifest"]) {
            return failure(
                "wrong type of processor",
                format!(
                    "The image `{image}` exists, but not for the processor architecture of the \
                     node{}.",
                    self.architecture(pod)
                        .map_or(String::new(), |name| format!(" (`{name}`)"))
                ),
                &["Build the image for the architecture of the node."],
            );
        }
        if has(&["x509:", "server gave http response to https client"]) {
            return failure(
                "the connection is not secure",
                format!("The node does not trust the connection to the registry `{registry}`."),
                &[
                    "Check the certificate of the registry, and add its issuer to the nodes of \
                     the cluster.",
                ],
            );
        }
        if reason == "RegistryUnavailable"
            || has(&[
                "no such host",
                "dial tcp",
                "i/o timeout",
                "connection refused",
                "tls handshake timeout",
                "connection reset",
                "service unavailable",
            ])
        {
            return failure(
                "the registry does not answer",
                format!(
                    "The node could not reach the registry `{registry}`. The most likely cause is a \
                     wrong host name, a firewall, or an outage of the registry."
                ),
                &[
                    "Check the host name in `image`.",
                    "Check that the nodes may connect to the registry.",
                ],
            );
        }
        if has(&["no space left on device"]) {
            return failure(
                "the disk of the node is full",
                format!("The node has no space to store the image `{image}`."),
                &["Delete unused images on the node, or give the node a larger disk."],
            );
        }
        // Registries hide a private repository from users without permission.
        let is_hidden = has(&[
            "repository does not exist or may require",
            "pull access denied",
        ]);
        let is_denied = has(&[
            "unauthorized",
            "authentication required",
            "no basic auth credentials",
            "forbidden",
            "access to the resource is denied",
            "denied:",
        ]);
        if is_hidden || is_denied {
            let secrets: Vec<String> = items(&pod["spec"]["imagePullSecrets"])
                .iter()
                .map(|secret| format!("`{}`", text(&secret["name"])))
                .collect();
            let credentials = if secrets.is_empty() {
                "The pod has no `imagePullSecrets`.".to_owned()
            } else {
                format!("The pod uses the credentials in {}.", list(&secrets))
            };
            let fact = if is_hidden {
                format!(
                    "The registry `{registry}` refused the download, because the image does not \
                     exist or because it is private."
                )
            } else {
                format!("The registry `{registry}` did not accept the credentials of the pod.")
            };
            return failure(
                "access denied",
                format!("{fact} {credentials}"),
                &[
                    "Check the spelling of `image`.",
                    "For a private image, create a Secret with `kubectl create secret \
                     docker-registry`, and name it in `imagePullSecrets`.",
                ],
            );
        }
        if has(&["not found", "manifest unknown", "name unknown"]) {
            return failure(
                "the image does not exist",
                format!(
                    "The registry `{registry}` does not contain {}. The most likely cause is a \
                     spelling error, or a build that did not upload the image.",
                    describe_image(image)
                ),
                &[
                    "Compare `image` with the tags in the registry.",
                    "Check that the build of this version succeeded.",
                ],
            );
        }
        let detail = answer.trim();
        failure(
            "",
            if detail.is_empty() {
                format!("The download of `{image}` failed, and the node reported no reason.")
            } else {
                format!("The download of `{image}` failed: {}.", quote(detail))
            },
            &[
                "Check the spelling of `image`.",
                "Check the events of the pod for the answer of the registry.",
            ],
        )
    }

    /// Returns the processor architecture of the node of a pod.
    fn architecture(&self, pod: &'a Value) -> Option<&'a str> {
        self.snapshot
            .get("", "Node", "", text(&pod["spec"]["nodeName"]))
            .and_then(|node| node["status"]["nodeInfo"]["architecture"].as_str())
    }
}

/// Returns the host of the registry in the name of an image.
fn registry(image: &str) -> &str {
    match image.split_once('/') {
        // Only a host contains a dot or a port.
        Some((host, _)) if host.contains(['.', ':']) || host == "localhost" => host,
        _ => DEFAULT_REGISTRY,
    }
}

/// Describes an image, with the tag as a separate word.
fn describe_image(image: &str) -> String {
    let name_start = image.rfind('/').map_or(0, |slash| slash + 1);
    if image.contains('@') {
        return format!("`{image}`");
    }
    match image[name_start..].split_once(':') {
        Some((_, tag)) => {
            let repository = &image[..image.len() - tag.len() - 1];
            format!("the tag `{tag}` of `{repository}`")
        }
        None => format!("the tag `latest` of `{image}`"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_of_an_image_has_a_registry_and_a_tag() {
        for (image, host, description) in [
            ("nginx", "docker.io", "the tag `latest` of `nginx`"),
            ("shop/api:1.2", "docker.io", "the tag `1.2` of `shop/api`"),
            (
                "registry.example.com:5000/shop/api:1.2",
                "registry.example.com:5000",
                "the tag `1.2` of `registry.example.com:5000/shop/api`",
            ),
            (
                "localhost/api",
                "localhost",
                "the tag `latest` of `localhost/api`",
            ),
            ("ghcr.io/a/b@sha256:0", "ghcr.io", "`ghcr.io/a/b@sha256:0`"),
        ] {
            assert_eq!(registry(image), host);
            assert_eq!(describe_image(image), description);
        }
    }
}

//! The failures before a program starts.

use serde_json::Value;

use super::{
    Diagnosis, Draft,
    exit::{Exit, unknown_start_failure},
    list, quoted_after,
};
use crate::{
    ObjectRef, Problem,
    object::{named, namespace, text},
    similar::closest,
};

/// The number of keys that a sentence lists.
const MAX_LISTED_KEYS: usize = 5;

/// Explains an error of the container runtime.
pub(super) fn runtime_failure(message: &str) -> Exit {
    let lower = message.to_lowercase();
    let has = |part: &str| lower.contains(part);
    let program = quoted_after(message, "exec:").map_or("the program".to_owned(), |program| {
        format!("the program `{program}`")
    });
    let known = |predicate: &str, fact: String, cause: &str, step: &str| Exit {
        problem: Problem::StartFailure,
        predicate: predicate.to_owned(),
        fact,
        cause: cause.to_owned(),
        steps: vec![step.to_owned()],
        has_log: false,
    };
    if has("oom-killed") || has("memory limit too low") {
        return Exit {
            problem: Problem::OutOfMemory,
            ..known(
                "has a memory limit that is too low",
                "The memory limit does not even allow the container to start.".to_owned(),
                "The most likely cause is a wrong unit, such as `128` or `128m` in place of `128Mi`.",
                "Correct `resources.limits.memory` of the container.",
            )
        };
    }
    if has("error mounting") {
        return known(
            "cannot mount a file or a folder",
            "The node could not mount a volume into the container.".to_owned(),
            "The most likely cause is a file at the place of a folder, or a folder at the place of \
             a file.",
            "Check `mountPath` and `subPath` in the `volumeMounts` of the container.",
        );
    }
    if has("exec format error") {
        return known(
            "has an image for another type of processor",
            format!("The node cannot run {program}, because it has the wrong format."),
            "The most likely cause is an image for another processor architecture.",
            "Build the image for the architecture of the node, such as `linux/amd64`.",
        );
    }
    if has("executable file not found") || has("no such file or directory") {
        return known(
            "cannot find its start command",
            format!("The image does not contain {program}, so the container cannot start."),
            "The most likely cause is a spelling error in `command`, or a script whose interpreter \
             is missing.",
            "Compare `command` and `args` with the files in the image.",
        );
    }
    if has("permission denied") {
        return known(
            "cannot run its start command",
            format!("The container may not run {program}."),
            "The most likely cause is a file without the permission to execute.",
            "Run `chmod +x` for the file in the Dockerfile, and build the image again.",
        );
    }
    unknown_start_failure(message)
}

/// A ConfigMap or a Secret that a pod needs, but that does not exist.
#[derive(Debug, PartialEq, Eq)]
struct Missing<'t> {
    kind: &'static str,
    name: &'t str,
    /// The key, if the object exists without it.
    key: Option<&'t str>,
}

/// Reads the messages of the kubelet about references in variables and volumes.
fn missing<'t>(pod: &'t Value, message: &'t str) -> Option<Missing<'t>> {
    // Volume: `references non-existent config key: KEY`, or `secret key`. The message
    // names only the volume.
    if let Some((_, key)) = message.split_once("references non-existent ") {
        let (_, key) = key.split_once("key: ")?;
        let volume = named(&pod["spec"]["volumes"], quoted_after(message, "volume")?)?;
        let sources = [
            ("ConfigMap", &volume["configMap"]["name"]),
            ("Secret", &volume["secret"]["secretName"]),
        ];
        return sources.into_iter().find_map(|(kind, name)| {
            Some(Missing {
                kind,
                name: name.as_str()?,
                key: Some(key.trim()),
            })
        });
    }
    // Variable: `couldn't find key KEY in ConfigMap NAMESPACE/NAME`.
    if let Some((_, rest)) = message.split_once("couldn't find key ") {
        let (key, rest) = rest.split_once(" in ")?;
        let mut words = rest.split_whitespace();
        let kind = match words.next()? {
            "ConfigMap" => "ConfigMap",
            "Secret" => "Secret",
            _ => return None,
        };
        let (_, name) = words.next()?.split_once('/')?;
        return Some(Missing {
            kind,
            name,
            key: Some(key),
        });
    }
    // Both: `configmap "NAME" not found`.
    [("configmap ", "ConfigMap"), ("secret ", "Secret")]
        .into_iter()
        .find_map(|(prefix, kind)| {
            let name = quoted_after(message, prefix)?;
            let sentence = format!("{prefix}\"{name}\" not found");
            message.contains(&sentence).then_some(Missing {
                kind,
                name,
                key: None,
            })
        })
}

impl<'a> Diagnosis<'_, 'a> {
    /// Explains a message about a missing ConfigMap or Secret. Returns `None` if the
    /// message has another meaning.
    pub(super) fn missing_configuration(
        &self,
        pod: &'a Value,
        workload: &ObjectRef,
        message: &str,
    ) -> Option<Draft> {
        let Missing { kind, name, key } = missing(pod, message)?;
        let namespace = namespace(pod);
        let reference = ObjectRef::new("", kind, namespace, name);
        let severity = self.severity(workload);
        let draft = |predicate: String, explanation: String| {
            let cause = format!("{reference}|{}", key.unwrap_or_default());
            Draft::new(
                Problem::MissingConfiguration,
                severity,
                workload.clone(),
                predicate,
                explanation,
            )
            .shared_cause(cause)
        };
        let optional = "If the program works without the value, set `optional: true` in the \
                        reference.";
        let Some(key) = key else {
            let hint = self.spelling_hint("", kind, namespace, name);
            return Some(
                draft(
                    format!("cannot start because the {kind} {name} does not exist"),
                    format!(
                        "The pod reads the {kind} `{name}`, but the namespace `{namespace}` does \
                         not contain it.{hint}"
                    ),
                )
                .step(format!(
                    "Create the {kind} `{name}`, or correct the name in the workload."
                ))
                .step(optional),
            );
        };
        let object = self.snapshot.get("", kind, namespace, name);
        let keys: Vec<&str> = object
            .and_then(|object| object["data"].as_object())
            .into_iter()
            .flatten()
            .map(|(key, _)| key.as_str())
            .collect();
        let hint = match closest(key, keys.iter().copied()) {
            Some(other) => {
                format!(
                    " The most likely cause is a spelling error, because the key `{other}` exists."
                )
            }
            None if (1..=MAX_LISTED_KEYS).contains(&keys.len()) => {
                let keys: Vec<String> = keys.iter().map(|key| format!("`{key}`")).collect();
                format!(" It contains {}.", list(&keys))
            }
            None => String::new(),
        };
        Some(
            draft(
                format!("cannot start because the {kind} {name} has no key {key}"),
                format!(
                    "The {kind} `{name}` exists, but it does not contain the key `{key}`.{hint}"
                ),
            )
            .step_at(
                format!("Add the key `{key}` to the {kind}, or correct the key in the workload."),
                reference.clone(),
            )
            .step(optional),
        )
    }
}

/// Explains why a container cannot start. The message comes from the state
/// `waiting`.
pub(super) fn start_failure(message: &str) -> Exit {
    if message.contains("runAsNonRoot") || message.contains("breaks non-root policy") {
        let (fact, cause) = if message.contains("non-numeric user") {
            (
                "The pod forbids the user root, and the image names its user with a text. \
                 Kubernetes can only check the number of a user.",
                "",
            )
        } else {
            (
                "The pod forbids the user root (`runAsNonRoot`), but the container would run as \
                 root.",
                "The most likely cause is an image without a `USER` instruction.",
            )
        };
        return Exit {
            problem: Problem::SecurityContext,
            predicate: "may not run as root".to_owned(),
            fact: fact.to_owned(),
            cause: cause.to_owned(),
            steps: vec![
                "Set `securityContext.runAsUser` to the number of a user other than 0.".to_owned(),
                "Or add a `USER` instruction with a number to the Dockerfile.".to_owned(),
            ],
            has_log: false,
        };
    }
    runtime_failure(message)
}

/// Returns the message in a state of a container.
pub(super) fn waiting_message(container: &Value) -> &str {
    text(&container["state"]["waiting"]["message"])
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_messages_of_the_kubelet_name_the_missing_object() {
        let pod = json!({"spec": {"volumes": [
            {"name": "config", "configMap": {"name": "settings"}},
            {"name": "tls", "secret": {"secretName": "shop-tls"}},
        ]}});
        for (message, expected) in [
            (
                r#"configmap "settings" not found"#,
                Some(("ConfigMap", "settings", None)),
            ),
            (
                r#"MountVolume.SetUp failed for volume "tls" : secret "shop-tls" not found"#,
                Some(("Secret", "shop-tls", None)),
            ),
            (
                "couldn't find key url in ConfigMap shop/settings",
                Some(("ConfigMap", "settings", Some("url"))),
            ),
            (
                "couldn't find key password in Secret shop/db",
                Some(("Secret", "db", Some("password"))),
            ),
            (
                r#"MountVolume.SetUp failed for volume "config" : configmap references non-existent config key: app.yaml"#,
                Some(("ConfigMap", "settings", Some("app.yaml"))),
            ),
            (
                r#"MountVolume.SetUp failed for volume "tls" : references non-existent secret key: ca.crt"#,
                Some(("Secret", "shop-tls", Some("ca.crt"))),
            ),
            (
                r#"MountVolume.SetUp failed for volume "x" : references non-existent secret key: a"#,
                None,
            ),
            (r#"secret "db" is forbidden"#, None),
            ("couldn't find key a in b", None),
            ("", None),
        ] {
            let found =
                missing(&pod, message).map(|missing| (missing.kind, missing.name, missing.key));
            assert_eq!(found, expected, "{message}");
        }
    }
}

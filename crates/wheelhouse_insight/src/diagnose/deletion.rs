//! The objects that do not disappear after their deletion.

use jiff::SignedDuration;
use serde_json::Value;

use super::{Diagnosis, Draft, quote};
use crate::{
    ObjectRef, Problem, Severity,
    age::long_duration,
    object::{condition_with, items, name, namespace, text, time},
};

/// A normal deletion ends within this time after the end of the grace period.
const PATIENCE: SignedDuration = SignedDuration::from_mins(5);

/// The conditions of a namespace that explain why its deletion does not end. The
/// first ones have the most precise messages.
const NAMESPACE_CONDITIONS: [&str; 5] = [
    "NamespaceDeletionDiscoveryFailure",
    "NamespaceDeletionGroupVersionParsingFailure",
    "NamespaceDeletionContentFailure",
    "NamespaceFinalizersRemaining",
    "NamespaceContentRemaining",
];

impl<'a> Diagnosis<'_, 'a> {
    pub(super) fn check_deletions(&mut self) {
        for object in self.snapshot.objects() {
            // The time already contains the grace period.
            let Some(deleted) = time(&object["metadata"]["deletionTimestamp"]) else {
                continue;
            };
            if self.since(deleted) <= PATIENCE {
                continue;
            }
            let Some(subject) = ObjectRef::of(object) else {
                continue;
            };
            let duration = long_duration(self.since(deleted));
            let kind = (subject.group.as_str(), subject.kind.as_str());
            let finalizers: Vec<&str> = items(&object["metadata"]["finalizers"])
                .iter()
                .map(text)
                .collect();
            let draft = if kind == ("", "Namespace") {
                Some(stuck_namespace(object, subject, &duration))
            } else if !finalizers.is_empty() {
                Some(self.blocked(object, subject, &duration, &finalizers))
            } else if kind == ("", "Pod") {
                self.stuck_pod(object, subject, &duration)
            } else {
                None
            };
            if let Some(draft) = draft {
                let metadata = &object["metadata"];
                let draft = draft
                    .since(Some(deleted))
                    .field(
                        object,
                        "metadata.deletionTimestamp",
                        &metadata["deletionTimestamp"],
                    )
                    .field(object, "metadata.finalizers", &metadata["finalizers"]);
                self.drafts.add(draft);
            }
        }
    }

    fn stuck_pod(&mut self, pod: &'a Value, subject: ObjectRef, duration: &str) -> Option<Draft> {
        // The finding about the node explains the cause.
        if let Some(id) = self.broken_nodes.get(text(&pod["spec"]["nodeName"])) {
            self.drafts.affect(*id, pod, Severity::Warning);
            return None;
        }
        Some(
            Draft::new(
                Problem::StuckDeletion,
                Severity::Warning,
                subject,
                "does not stop",
                format!(
                    "Someone deleted the pod, and its time to stop ended {duration} ago. The most \
                     likely cause is a node that cannot stop the containers."
                ),
            )
            .step("Check the state and the events of the node.")
            .step(
                "If the node is gone, delete the pod with a grace period of zero. Two copies can \
                 run if the node still works.",
            ),
        )
    }

    fn blocked(
        &self,
        object: &'a Value,
        subject: ObjectRef,
        duration: &str,
        finalizers: &[&str],
    ) -> Draft {
        let draft = |cause: String| {
            Draft::new(
                Problem::StuckDeletion,
                Severity::Warning,
                subject.clone(),
                "waits for its deletion",
                format!("Someone deleted the object {duration} ago, but it still exists. {cause}"),
            )
        };
        // The first finalizer without a special meaning belongs to a controller.
        let controller = finalizers.iter().find(|finalizer| {
            !matches!(
                **finalizer,
                "kubernetes.io/pvc-protection"
                    | "kubernetes.io/pv-protection"
                    | "foregroundDeletion"
                    | "orphan"
            )
        });
        if let Some(finalizer) = controller {
            return draft(format!(
                "The controller behind the finalizer `{finalizer}` must clean up first, and it did \
                 not finish."
            ))
            .step("Check that the controller runs, and read its log.")
            .step(
                "Only if the controller does not exist anymore, remove the finalizer from \
                 `metadata.finalizers`. Its external resources then stay.",
            );
        }
        if finalizers.contains(&"kubernetes.io/pvc-protection") {
            let users: Vec<ObjectRef> = self
                .snapshot
                .pods()
                .iter()
                .filter(|pod| namespace(pod) == namespace(object))
                .filter(|pod| self.claims(pod).any(|claim| claim == name(object)))
                .filter_map(|pod| ObjectRef::of(pod))
                .collect();
            return draft(
                "A pod still uses the claim, and Kubernetes protects its data.".to_owned(),
            )
            .step("Delete the pods that use the claim, or remove the volume from their workload.")
            .affects(users);
        }
        if finalizers.contains(&"kubernetes.io/pv-protection") {
            return draft(
                "A claim still uses the volume, and Kubernetes protects its data.".to_owned(),
            )
            .step("Delete the PersistentVolumeClaim that uses the volume.");
        }
        draft(
            "Kubernetes first deletes the objects that it owns, and at least one still exists."
                .to_owned(),
        )
        .step("Look for owned objects that also wait for their deletion.")
    }
}

fn stuck_namespace(object: &Value, subject: ObjectRef, duration: &str) -> Draft {
    let conditions: Vec<&Value> = NAMESPACE_CONDITIONS
        .iter()
        .filter_map(|kind| condition_with(object, kind, "True"))
        .collect();
    let first = conditions.first().copied().unwrap_or(&Value::Null);
    let is_discovery = text(&first["type"]) == "NamespaceDeletionDiscoveryFailure";
    let message = quote(text(&first["message"]));
    let cause = if is_discovery {
        format!("The cluster cannot list all types of objects: {message}.")
    } else if message.is_empty() {
        "The cluster did not report the reason.".to_owned()
    } else {
        format!("Some objects in it do not disappear: {message}.")
    };
    let draft = Draft::new(
        Problem::StuckDeletion,
        Severity::Warning,
        subject,
        "waits for its deletion",
        format!("Someone deleted the namespace {duration} ago, but it still exists. {cause}"),
    );
    let draft = conditions
        .into_iter()
        .fold(draft, |draft, condition| draft.condition(object, condition));
    if is_discovery {
        draft
            .step("Look for an APIService that is not available (`kubectl get apiservices`).")
            .step("Repair the program behind the APIService, or delete the APIService.")
    } else {
        draft
            .step("Look for objects in the namespace that wait for their deletion.")
            .step("Check that the controllers behind their finalizers run.")
    }
}

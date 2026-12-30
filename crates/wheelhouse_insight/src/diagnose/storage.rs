//! The problems of claims for volumes.

use jiff::SignedDuration;
use serde_json::Value;

use super::{Diagnosis, Draft, quote};
use crate::{
    ObjectRef, Problem, Severity,
    event::Event,
    object::{name, namespace, text, time},
};

/// Storage providers create a volume within this time.
const PATIENCE: SignedDuration = SignedDuration::from_mins(5);

const STORAGE_GROUP: &str = "storage.k8s.io";

/// The annotation of the StorageClass for claims without a class.
const DEFAULT_CLASS: &str = "storageclass.kubernetes.io/is-default-class";

impl<'a> Diagnosis<'_, 'a> {
    pub(super) fn check_claims(&mut self) {
        for claim in self.snapshot.of_kind("", "PersistentVolumeClaim") {
            let draft = match text(&claim["status"]["phase"]) {
                "Pending" => self.pending_claim(claim),
                "Lost" => lost_claim(claim),
                _ => None,
            };
            if let Some(draft) = draft {
                let draft = draft.field(claim, "status.phase", &claim["status"]["phase"]);
                let id = self.drafts.add(draft);
                self.broken_claims
                    .insert((namespace(claim), name(claim)), id);
            }
        }
    }

    fn pending_claim(&self, claim: &'a Value) -> Option<Draft> {
        let subject = ObjectRef::of(claim)?;
        let since = time(&claim["metadata"]["creationTimestamp"]);
        let events: Vec<&Event> = self.snapshot.events(claim).collect();
        let class = claim["spec"]["storageClassName"].as_str();
        // A pod can only raise the severity.
        let draft = |predicate: &str, explanation: String| {
            Draft::new(
                Problem::UnboundClaim,
                Severity::Warning,
                subject.clone(),
                predicate,
                explanation,
            )
            .cause(predicate)
            .since(since)
            .field(
                claim,
                "spec.storageClassName",
                &claim["spec"]["storageClassName"],
            )
        };
        let failure = events
            .iter()
            .find(|event| matches!(event.reason, "ProvisioningFailed" | "FailedBinding"));

        // An empty class means that the claim waits for a volume of a person.
        if let Some(class) = class.filter(|class| !class.is_empty()) {
            if self
                .snapshot
                .is_missing(STORAGE_GROUP, "StorageClass", "", class)
            {
                let hint = self.spelling_hint(STORAGE_GROUP, "StorageClass", "", class);
                return Some(
                    draft(
                        &format!("gets no volume: the StorageClass {class} does not exist"),
                        format!(
                            "A StorageClass tells the cluster how to create a volume, and the \
                             cluster has none with the name `{class}`.{hint}"
                        ),
                    )
                    .step("Compare `storageClassName` with the StorageClasses of the cluster.")
                    .step(
                        "Delete the claim and create it again with the correct name, because the \
                         name cannot change.",
                    )
                    .event(claim, failure.copied()),
                );
            }
        } else if class.is_none() && self.has_no_default_class() {
            return Some(
                draft(
                    "gets no volume: the cluster has no default StorageClass",
                    "The claim names no StorageClass, and the cluster has no default one, so \
                     nothing creates a volume."
                        .to_owned(),
                )
                .step("Set `storageClassName` in the claim.")
                .step(format!(
                    "Or mark a StorageClass with the annotation `{DEFAULT_CLASS}: \"true\"`."
                ))
                .event(claim, failure.copied()),
            );
        }
        if let Some(failure) = failure.filter(|event| event.reason == "ProvisioningFailed") {
            return Some(
                draft(
                    "gets no volume: the storage provider reports an error",
                    format!(
                        "The storage driver could not create the volume: {}.",
                        quote(failure.message)
                    ),
                )
                .step("Check the quota and the permissions of the storage driver at your provider.")
                .step("Check the size, the access modes, and the StorageClass of the claim.")
                .event(claim, Some(*failure)),
            );
        }
        if !self.is_older(since, PATIENCE) {
            return None;
        }
        // The driver gets the request only after this event. Before, the claim waits
        // for a pod, which is normal.
        let request = events
            .iter()
            .find(|event| event.reason == "ExternalProvisioning");
        if let Some(request) = request {
            return Some(
                draft(
                    "gets no volume: the storage driver does not answer",
                    "The cluster asked the storage driver for a volume, and the driver did not \
                     answer. The most likely cause is a driver that is not installed or that does \
                     not run."
                        .to_owned(),
                )
                .step("Check that the pods of the storage driver run.")
                .event(claim, Some(*request)),
            );
        }
        failure.map(|failure| {
            draft(
                "gets no volume: no free volume matches",
                "The claim can only use an existing PersistentVolume, and none matches its size, \
                 access modes, and class."
                    .to_owned(),
            )
            .step("Create a matching PersistentVolume.")
            .step("Or set `storageClassName` to a class that creates volumes.")
            .event(claim, Some(*failure))
        })
    }

    fn has_no_default_class(&self) -> bool {
        self.snapshot.is_complete(STORAGE_GROUP, "StorageClass")
            && !self
                .snapshot
                .of_kind(STORAGE_GROUP, "StorageClass")
                .iter()
                .any(|class| class["metadata"]["annotations"][DEFAULT_CLASS] == "true")
    }
}

fn lost_claim(claim: &Value) -> Option<Draft> {
    let volume = text(&claim["spec"]["volumeName"]);
    let draft = Draft::new(
        Problem::UnboundClaim,
        Severity::Critical,
        ObjectRef::of(claim)?,
        "lost its volume",
        format!(
            "The PersistentVolume `{volume}` of the claim does not exist anymore, so pods cannot \
             reach the data."
        ),
    );
    Some(
        draft
            .cause("lost")
            .step("Restore the volume from a backup, and create a PersistentVolume for it.")
            .step("If the data has no value, delete the claim and create it again."),
    )
}

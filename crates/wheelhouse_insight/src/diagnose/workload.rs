//! The problems of workloads that their pods do not show.

use serde_json::Value;

use super::{Diagnosis, Draft, RECENT, quote, quoted_after};
use crate::{
    ObjectRef, Problem, Severity,
    age::long_duration,
    object::{condition, condition_with, controller, text, time},
    summary::status_number,
};

/// The time limit of an update that the API server sets.
const DEFAULT_PROGRESS_DEADLINE_SECONDS: i64 = 600;

/// The kinds of workloads, except for the Job.
pub(super) const KINDS: [(&str, &str); 5] = [
    ("apps", "Deployment"),
    ("apps", "StatefulSet"),
    ("apps", "DaemonSet"),
    ("apps", "ReplicaSet"),
    ("", "ReplicationController"),
];

/// Returns the number of pods that a workload should have.
pub(super) fn desired_pods(workload: &Value) -> i64 {
    match text(&workload["kind"]) {
        "DaemonSet" => status_number(workload, "desiredNumberScheduled"),
        "Job" => i64::from(workload["spec"]["suspend"] != true),
        _ => workload["spec"]["replicas"].as_i64().unwrap_or(1),
    }
}

fn existing_pods(workload: &Value) -> i64 {
    match text(&workload["kind"]) {
        "DaemonSet" => status_number(workload, "currentNumberScheduled"),
        "Job" => status_number(workload, "active"),
        _ => status_number(workload, "replicas"),
    }
}

impl<'a> Diagnosis<'_, 'a> {
    pub(super) fn check_workloads(&mut self) {
        for (group, kind) in KINDS {
            for workload in self.snapshot.of_kind(group, kind) {
                // The Deployment repeats the conditions of its ReplicaSets.
                if kind == "ReplicaSet" && controller(workload).is_some() {
                    continue;
                }
                self.check_workload(workload);
            }
        }
        for job in self.snapshot.of_kind("batch", "Job") {
            let is_over = ["Complete", "Failed"]
                .iter()
                .any(|kind| condition_with(job, kind, "True").is_some());
            if !is_over {
                self.check_workload(job);
            }
        }
    }

    fn check_workload(&mut self, workload: &'a Value) {
        let Some(subject) = self.snapshot.workload_of(workload) else {
            return;
        };
        if desired_pods(workload) == 0 {
            return;
        }
        if let Some(draft) = self.rejected_pods(workload, &subject) {
            self.drafts.add(draft);
            return;
        }
        let stuck = condition_with(workload, "Progressing", "False")
            .filter(|condition| condition["reason"] == "ProgressDeadlineExceeded");
        if let Some(condition) = stuck {
            // The finding about the pods explains the cause.
            if let Some(draft) = self.drafts.about(&subject) {
                draft.push_condition(workload, condition);
            } else {
                self.drafts.add(stuck_rollout(workload, subject, condition));
            }
        }
    }

    /// Explains why the API server refuses the new pods of a workload.
    fn rejected_pods(&self, workload: &'a Value, subject: &ObjectRef) -> Option<Draft> {
        let failure = condition_with(workload, "ReplicaFailure", "True")
            .filter(|condition| condition["reason"] == "FailedCreate");
        // Some workloads have no such condition, and report only an event.
        let event = self
            .snapshot
            .events(workload)
            .find(|event| event.reason == "FailedCreate")
            .filter(|event| !self.is_older(event.last_seen, RECENT));
        let lacks_pods = existing_pods(workload) < desired_pods(workload);
        let message = match (failure, event) {
            (Some(failure), _) => text(&failure["message"]),
            (None, Some(event)) if lacks_pods => event.message,
            _ => return None,
        };
        let draft = explain_rejection(message, subject.clone(), self.severity(subject));
        let draft = match failure {
            Some(failure) => draft
                .condition(workload, failure)
                .since(time(&failure["lastTransitionTime"])),
            None => draft.event(workload, event),
        };
        Some(draft)
    }
}

fn explain_rejection(message: &str, subject: ObjectRef, severity: Severity) -> Draft {
    let namespace = subject.namespace.clone().unwrap_or_default();
    let draft = |predicate: &str, explanation: String| {
        Draft::new(
            Problem::RejectedPods,
            severity,
            subject.clone(),
            predicate,
            explanation,
        )
        .cause(predicate)
    };
    // The form is `exceeded quota: NAME, requested: A, used: B, limited: C`.
    if let Some((_, rest)) = message.split_once("exceeded quota: ") {
        let value = |label: &str| {
            rest.split_once(label).map_or("", |(_, value)| {
                value.split(", ").next().unwrap_or_default()
            })
        };
        let quota = rest.split(',').next().unwrap_or_default();
        let [requested, used, limited] = ["requested: ", "used: ", "limited: "].map(value);
        let numbers = if [requested, used, limited].contains(&"") {
            String::new()
        } else {
            format!(
                " The new pod requests `{requested}`, but `{used}` of `{limited}` is already in \
                 use."
            )
        };
        return draft(
            "cannot create pods: the quota is used up",
            format!(
                "The quota `{quota}` limits the resources of the namespace `{namespace}`, and a \
                 new pod exceeds it.{numbers}"
            ),
        )
        .step("Stop pods that you do not need in the namespace.")
        .step("Lower `resources` of the workload, or ask an administrator to raise the quota.");
    }
    if let Some((_, rest)) = message.split_once("failed quota: ") {
        return draft(
            "cannot create pods: the quota needs resource settings",
            format!(
                "A quota of the namespace `{namespace}` requires resource settings in each \
                 container: {}.",
                quote(rest)
            ),
        )
        .step("Set `resources.requests` and `resources.limits` for all containers.");
    }
    if message.contains("violates PodSecurity") {
        let level = quoted_after(message, "violates PodSecurity").unwrap_or("unknown");
        let details = message
            .split_once("\": ")
            .map_or(message, |(_, details)| details);
        return draft(
            "cannot create pods: the security rules forbid them",
            format!(
                "The namespace `{namespace}` accepts only pods with the security level `{level}`, \
                 and the pod breaks the rule: {}.",
                quote(details)
            ),
        )
        .step("Change `securityContext` of the pod and of its containers as the message says.");
    }
    if let Some(account) = quoted_after(message, "serviceaccount ") {
        return draft(
            "cannot create pods: the ServiceAccount does not exist",
            format!(
                "The pod uses the ServiceAccount `{account}`, but the namespace `{namespace}` does \
                 not contain it."
            ),
        )
        .step(format!(
            "Create the ServiceAccount `{account}`, or correct `serviceAccountName`."
        ));
    }
    if message.contains("failed calling webhook") {
        let webhook = quoted_after(message, "failed calling webhook").unwrap_or("unknown");
        return draft(
            "cannot create pods: a webhook does not answer",
            format!(
                "The cluster must ask the webhook `{webhook}` about each new pod, and the webhook \
                 does not answer."
            ),
        )
        .step("Check that the pods and the Service of the webhook run.");
    }
    if message.contains("denied the request") {
        return draft(
            "cannot create pods: a rule of the cluster rejects them",
            format!("A webhook rejected the pod: {}.", quote(message)),
        )
        .step("Change the pod as the message says, or ask the owner of the rule.");
    }
    draft(
        "cannot create pods",
        format!("The cluster rejected the new pod: {}.", quote(message)),
    )
    .step("Change the pod template as the message says.")
}

fn stuck_rollout(workload: &Value, subject: ObjectRef, progress: &Value) -> Draft {
    let desired = desired_pods(workload);
    let updated = status_number(workload, "updatedReplicas");
    let available = status_number(workload, "availableReplicas");
    let limit = workload["spec"]["progressDeadlineSeconds"]
        .as_i64()
        .unwrap_or(DEFAULT_PROGRESS_DEADLINE_SECONDS);
    let limit = long_duration(jiff::SignedDuration::from_secs(limit));
    let is_available =
        condition(workload, "Available").is_some_and(|condition| condition["status"] == "True");
    let severity = if is_available {
        Severity::Warning
    } else {
        Severity::Critical
    };
    Draft::new(
        Problem::StuckRollout,
        severity,
        subject,
        "does not finish its update",
        format!(
            "The update made no progress for {limit}. {updated} of {desired} pods have the new \
             version, and {available} pods are available."
        ),
    )
    .step("Open the newest pods, and look for the reason why they are not ready.")
    .step("Return to the previous version (`kubectl rollout undo`), if users notice the problem.")
    .since(time(&progress["lastTransitionTime"]))
    .condition(workload, progress)
}

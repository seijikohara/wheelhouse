//! The problems of autoscalers.

use jiff::SignedDuration;
use serde_json::Value;

use super::{Diagnosis, Draft, quote};
use crate::{
    ObjectRef, Problem, Severity,
    object::{condition_with, group_of_version, namespace, text, time},
};

/// New pods have no metrics for a moment.
const PATIENCE: SignedDuration = SignedDuration::from_mins(3);

impl<'a> Diagnosis<'_, 'a> {
    pub(super) fn check_autoscalers(&mut self) {
        for autoscaler in self
            .snapshot
            .of_kind("autoscaling", "HorizontalPodAutoscaler")
        {
            let target = &autoscaler["spec"]["scaleTargetRef"];
            let target = ObjectRef::new(
                group_of_version(text(&target["apiVersion"])),
                text(&target["kind"]),
                namespace(autoscaler),
                text(&target["name"]),
            );
            let broken = condition_with(autoscaler, "AbleToScale", "False")
                .or_else(|| condition_with(autoscaler, "ScalingActive", "False"))
                // A person turned the workload off.
                .filter(|condition| condition["reason"] != "ScalingDisabled");
            let Some((condition, subject)) = broken.zip(ObjectRef::of(autoscaler)) else {
                continue;
            };
            let since = time(&condition["lastTransitionTime"]);
            if !self.is_older(since, PATIENCE) {
                continue;
            }
            // Pods that do not run have no metrics.
            if let Some(draft) = self.drafts.about(&target) {
                draft.push_condition(autoscaler, condition);
                continue;
            }
            let draft = explain(subject, &target, condition)
                .since(since)
                .condition(autoscaler, condition);
            self.drafts.add(draft);
        }
    }
}

fn explain(subject: ObjectRef, target: &ObjectRef, condition: &Value) -> Draft {
    let (reason, message) = (text(&condition["reason"]), text(&condition["message"]));
    let draft = |predicate: &str, explanation: String| {
        Draft::new(
            Problem::Autoscaler,
            Severity::Warning,
            subject.clone(),
            predicate,
            explanation,
        )
        .cause(predicate)
    };
    let unchanged = "Until then, the number of pods does not follow the load.";
    if condition["type"] == "AbleToScale" {
        return if message.contains("not found") {
            draft(
                "cannot find its workload",
                format!(
                    "The autoscaler controls the {} `{}`, which does not exist.",
                    target.kind, target.name
                ),
            )
            .step("Correct `scaleTargetRef`, or delete the autoscaler.")
        } else {
            draft(
                "cannot change the number of pods",
                format!(
                    "The autoscaler cannot scale the {} `{}`: {}.",
                    target.kind,
                    target.name,
                    quote(message)
                ),
            )
            .step("Check that `scaleTargetRef` names a workload that can have many pods.")
        };
    }
    if message.contains("missing request for") {
        let resource = message
            .split_once("missing request for ")
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .unwrap_or("the resource");
        return draft(
            "cannot calculate the load: a resource request is missing",
            format!(
                "The autoscaler compares the use of `{resource}` with the request of the \
                 containers, and at least one container has no request. {unchanged}"
            ),
        )
        .step_at(
            format!("Set `resources.requests.{resource}` for all containers of the workload."),
            target.clone(),
        );
    }
    let is_resource = matches!(
        reason,
        "FailedGetResourceMetric" | "FailedGetContainerResourceMetric"
    );
    let has_no_server = [
        "could not find the requested resource",
        "currently unable to handle the request",
        "no matches for kind",
    ]
    .iter()
    .any(|part| message.contains(part));
    if is_resource && has_no_server {
        return draft(
            "gets no CPU or memory metrics",
            format!(
                "The cluster offers no metrics of pods. The most likely cause is a `metrics-server` \
                 that is not installed or that does not run. {unchanged}"
            ),
        )
        .step("Install `metrics-server`, or check its pods in the namespace `kube-system`.");
    }
    if matches!(reason, "InvalidSelector" | "AmbiguousSelector") {
        return draft(
            "cannot tell which pods belong to its workload",
            format!(
                "The autoscaler cannot use the selector: {}.",
                quote(message)
            ),
        )
        .step("Check that only one autoscaler and one workload select the same pods.");
    }
    let provider = match reason {
        "FailedGetExternalMetric" => "Check that the provider of external metrics runs.",
        "FailedGetPodsMetric" | "FailedGetObjectMetric" => {
            "Check that the provider of custom metrics runs."
        }
        _ => "Check that `metrics-server` runs, and that the pods are ready.",
    };
    draft(
        "cannot read its metrics",
        format!(
            "The autoscaler got no value for a metric: {}. {unchanged}",
            quote(message)
        ),
    )
    .step(provider)
    .step("Check the names of the metrics in the autoscaler.")
}
